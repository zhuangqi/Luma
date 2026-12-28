use super::*;
use rustls::{
    pki_types::{CertificateDer, PrivatePkcs8KeyDer},
    server::WebPkiClientVerifier,
    ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection, StreamOwned,
};

#[derive(Serialize, Deserialize)]
pub(crate) struct Identity {
    cert: Vec<u8>,
    key: Vec<u8>,
}

impl Identity {
    pub fn generate() -> io::Result<Self> {
        let pair = rcgen::generate_simple_self_signed(vec!["luma.local".into()])
            .map_err(io::Error::other)?;
        Ok(Self {
            cert: pair.cert.der().to_vec(),
            key: pair.key_pair.serialize_der(),
        })
    }
    pub fn storage_key(&self) -> [u8; 32] {
        blake3::derive_key("app.luma.capture local transfer journal v1", &self.key)
    }
    pub fn id(&self) -> String {
        blake3::hash(&self.cert).to_hex().to_string()
    }

    #[cfg(target_os = "macos")]
    pub fn load(_: &Path) -> io::Result<Self> {
        use security_framework::passwords::*;
        const SERVICE: &str = "app.luma.capture.transfer";
        match get_generic_password(SERVICE, "identity-v1") {
            Ok(data) => Ok(serde_json::from_slice(&data)?),
            Err(e) if e.code() == -25300 => {
                let key = Self::generate()?;
                set_generic_password(SERVICE, "identity-v1", &serde_json::to_vec(&key)?)
                    .map_err(io::Error::other)?;
                Ok(key)
            }
            Err(e) => Err(io::Error::other(e)),
        }
    }

    #[cfg(windows)]
    pub fn load(dir: &Path) -> io::Result<Self> {
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};
        fn protect(mut data: Vec<u8>, seal: bool) -> io::Result<Vec<u8>> {
            let input = CRYPT_INTEGER_BLOB {
                cbData: data.len() as u32,
                pbData: data.as_mut_ptr(),
            };
            let mut out = CRYPT_INTEGER_BLOB::default();
            unsafe {
                let ok = if seal {
                    CryptProtectData(
                        &input,
                        null(),
                        null(),
                        null(),
                        null(),
                        CRYPTPROTECT_UI_FORBIDDEN,
                        &mut out,
                    )
                } else {
                    CryptUnprotectData(
                        &input,
                        null_mut(),
                        null(),
                        null(),
                        null(),
                        CRYPTPROTECT_UI_FORBIDDEN,
                        &mut out,
                    )
                };
                if ok == 0 {
                    return Err(io::Error::last_os_error());
                }
                let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
                LocalFree(out.pbData.cast());
                Ok(bytes)
            }
        }
        let file = dir.join("identity.dpapi");
        if file.try_exists()? {
            return Ok(serde_json::from_slice(&protect(fs::read(file)?, false)?)?);
        }
        let key = Self::generate()?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(&protect(serde_json::to_vec(&key)?, true)?)?;
        tmp.persist_noclobber(file)?;
        Ok(key)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    pub fn load(_: &Path) -> io::Result<Self> {
        Self::generate()
    }

    // Bootstrap with public certificates only. The preface is untrusted: both TLS
    // peers prove key possession, then check the exact leaf against the stored pin
    // or compare an exporter bound to this handshake before accepting any payload.
    // ring is portable to the project’s LLVM-MinGW cross target.
    #[allow(deprecated)]
    pub fn connect(&self, mut tcp: TcpStream, client: bool) -> io::Result<Session> {
        tcp.set_nodelay(true)?;
        tcp.set_read_timeout(Some(Duration::from_secs(12)))?;
        tcp.set_write_timeout(Some(Duration::from_secs(12)))?;
        tcp.write_all(b"LUMA\x03")?;
        write_frame(&mut tcp, &self.cert)?;
        let mut magic = [0; 5];
        tcp.read_exact(&mut magic)?;
        if &magic != b"LUMA\x03" {
            return Err(err("协议版本不兼容"));
        }
        let remote = read_frame(&mut tcp, 4096)?;
        let pin = blake3::hash(&remote).to_hex().to_string();
        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from(remote.clone()))
            .map_err(io::Error::other)?;
        let chain = vec![CertificateDer::from(self.cert.clone())];
        let key = PrivatePkcs8KeyDer::from(self.key.clone()).into();
        macro_rules! handshake {
            ($conn:expr) => {{
                let mut conn = $conn.map_err(io::Error::other)?;
                while conn.is_handshaking() {
                    conn.complete_io(&mut tcp)?;
                }
                if conn
                    .peer_certificates()
                    .and_then(|p| p.first())
                    .map(|c| c.as_ref())
                    != Some(&remote[..])
                {
                    return Err(err("设备身份不匹配"));
                }
                let bytes = conn
                    .export_keying_material([0; 4], b"EXPORTER-Luma-pair-v1", None)
                    .map_err(io::Error::other)?;
                let code = format!("{:06}", u32::from_be_bytes(bytes) % 1_000_000);
                tcp.set_read_timeout(Some(Duration::from_secs(75)))?;
                Ok(Session {
                    pin,
                    code,
                    wire: Box::new(StreamOwned::new(conn, tcp)),
                })
            }};
        }
        if client {
            let cfg = ClientConfig::builder_with_provider(
                rustls::crypto::ring::default_provider().into(),
            )
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(io::Error::other)?
            .with_root_certificates(roots)
            .with_client_auth_cert(chain, key)
            .map_err(io::Error::other)?;
            handshake!(ClientConnection::new(
                Arc::new(cfg),
                "luma.local".try_into().unwrap()
            ))
        } else {
            let auth = WebPkiClientVerifier::builder_with_provider(
                Arc::new(roots),
                rustls::crypto::ring::default_provider().into(),
            )
            .build()
            .map_err(io::Error::other)?;
            let cfg = ServerConfig::builder_with_provider(
                rustls::crypto::ring::default_provider().into(),
            )
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(io::Error::other)?
            .with_client_cert_verifier(auth)
            .with_single_cert(chain, key)
            .map_err(io::Error::other)?;
            handshake!(ServerConnection::new(Arc::new(cfg)))
        }
    }
}
pub trait Channel: Read + Write + Send {}
impl<T: Read + Write + Send> Channel for T {}
pub struct Session {
    pub pin: String,
    pub code: String,
    pub wire: Box<dyn Channel>,
}

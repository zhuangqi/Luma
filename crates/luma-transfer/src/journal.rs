//! Each task has one encrypted outbox record or one receiver checkpoint.
//! No TLS keys, sockets, or native hash states are serialized. The filename
//! is authenticated too, so records cannot be moved between peers or jobs.
use super::*;
use resume::Key;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) const RETAIN: u64 = 7 * 24 * 3600;
const RECORD_LIMIT: u64 = 6 * MAX_TEXT as u64;
#[derive(Default)]
pub struct Restored {
    pub jobs: Vec<Ticket>,
    pub suspended: Vec<(Key, i32)>,
    pub texts: VecDeque<(Key, String)>,
}
fn parse_key(name: &str) -> Option<Key> {
    let (pin, token) = name.strip_prefix("in-")?.split_once('-')?;
    if pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let key = (
        pin.to_string(),
        u128::from_str_radix(token, 16).ok()?.to_be_bytes(),
    );
    (incoming(&key) == name).then_some(key)
}
fn expired(stamp: u128) -> bool {
    now().saturating_sub((stamp / 1_000_000_000) as u64) > RETAIN
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut result = [0; N];
    getrandom::getrandom(&mut result).map_err(|_| err("无法生成任务标识"))?;
    Ok(result)
}
fn hex(id: [u8; 16]) -> String {
    format!("{:032x}", u128::from_be_bytes(id))
}
fn incoming(key: &Key) -> String {
    format!("in-{}-{}", key.0, hex(key.1))
}
#[derive(Clone)]
pub struct Ticket {
    pub pin: String,
    pub token: [u8; 16],
    pub text: bool,
    pub active: bool,
    stamp: u128,
}
impl Ticket {
    fn name(&self) -> String {
        format!(
            "out-{:032x}-{}-{}-{}",
            self.stamp,
            self.pin,
            hex(self.token),
            if self.text { "t" } else { "f" }
        )
    }
    fn active_name(&self) -> String {
        format!("live-{}", self.name())
    }
    fn parse(name: &str) -> Option<Self> {
        let active = name.starts_with("live-");
        let name = name.strip_prefix("live-").unwrap_or(name);
        let mut parts = name.strip_prefix("out-")?.split('-');
        let stamp = u128::from_str_radix(parts.next()?, 16).ok()?;
        let pin = parts.next()?.to_owned();
        if pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let token = u128::from_str_radix(parts.next()?, 16).ok()?.to_be_bytes();
        let t = Self {
            pin,
            token,
            active,
            text: parts.next()? == "t",
            stamp,
        };
        (t.name() == name).then_some(t)
    }
}

#[derive(Serialize, Deserialize)]
pub enum Record {
    Open(Box<Checkpoint>),
    Closed(u64),
    Text(String),
}
#[derive(Serialize, Deserialize)]
struct Saved {
    time: u128,
    record: Record,
}
pub struct Vault {
    dir: PathBuf,
    key: LessSafeKey,
    gate: Mutex<()>,
}
impl Vault {
    pub fn new(dir: &Path, id: &Identity) -> io::Result<Self> {
        let dir = dir.join("Resume-v1");
        fs::create_dir_all(&dir)?;
        let key = UnboundKey::new(&AES_256_GCM, &id.storage_key())
            .map_err(|_| err("无法初始化任务存储"))?;
        Ok(Self {
            dir,
            key: LessSafeKey::new(key),
            gate: Mutex::new(()),
        })
    }
    fn seal(
        &self,
        name: &str,
        mut data: Vec<u8>,
        sync: bool,
    ) -> io::Result<tempfile::NamedTempFile> {
        if data.len() > MAX_IMAGE + 1024 {
            return Err(err("任务清单过大"));
        }
        let nonce = random::<12>()?;
        self.key
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(name.as_bytes()),
                &mut data,
            )
            .map_err(|_| err("任务加密失败"))?;
        let mut f = tempfile::NamedTempFile::new_in(&self.dir)?;
        f.write_all(&nonce)?;
        f.write_all(&data)?;
        if sync {
            f.as_file().sync_data()?
        }
        Ok(f)
    }
    fn open(&self, name: &str, limit: u64) -> io::Result<Vec<u8>> {
        let path = self.dir.join(name);
        let name = name.strip_prefix("live-").unwrap_or(name);
        let m = path.symlink_metadata()?;
        if !m.is_file() || m.len() > limit + 1024 + 28 {
            return Err(err("无效的断点记录"));
        }
        let mut f = fs::File::open(path)?;
        let mut nonce = [0; 12];
        f.read_exact(&mut nonce)?;
        let mut bytes = Vec::with_capacity(m.len() as usize);
        f.take(limit + 1024 + 28).read_to_end(&mut bytes)?;
        let size = self
            .key
            .open_in_place(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(name.as_bytes()),
                &mut bytes,
            )
            .map_err(|_| err("任务记录校验失败"))?
            .len();
        bytes.truncate(size);
        Ok(bytes)
    }
    pub fn prepare(&self, pin: &str, body: Payload, cancelled: &AtomicBool) -> io::Result<Ticket> {
        let check = || {
            if cancelled.load(SeqCst) {
                Err(err("已取消"))
            } else {
                Ok(())
            }
        };
        check()?;
        let t = Ticket {
            pin: pin.into(),
            token: random()?,
            stamp: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            text: matches!(body, Payload::Text(_)),
            active: false,
        };
        let plan = Plan::prepare(body, check)?;
        check()?;
        let f = self.seal(&t.name(), plan.encode()?, true)?;
        let _lock = self.gate.lock().unwrap();
        check()?;
        f.persist_noclobber(self.dir.join(t.name()))?;
        Ok(t)
    }
    pub fn load(&self, t: &Ticket) -> io::Result<Plan> {
        let path = if t.active { t.active_name() } else { t.name() };
        Plan::decode(self.open(&path, MAX_IMAGE as u64)?)
    }
    // Once the peer has created a checkpoint, persist the change of state
    // before sending any payload. A reboot must then require a known token,
    // never silently start a second copy if the inbox was reset.
    pub fn activate(&self, t: &Ticket) -> io::Result<()> {
        if !t.active {
            let _lock = self.gate.lock().unwrap();
            fs::rename(self.dir.join(t.name()), self.dir.join(t.active_name()))?;
        }
        self.touch(t);
        Ok(())
    }
    pub fn touch(&self, t: &Ticket) {
        if let Ok(file) = fs::OpenOptions::new()
            .write(true)
            .open(self.dir.join(t.active_name()))
        {
            let _ = file.set_modified(SystemTime::now());
        }
    }
    pub fn remove(&self, t: &Ticket) {
        let _ = fs::remove_file(self.dir.join(t.active_name()));
        if !t.active {
            let _ = fs::remove_file(self.dir.join(t.name()));
        }
    }
    pub fn queue(&self, trust: &Trust, inbox: &Path) -> io::Result<Restored> {
        let mut restored = Restored::default();
        let mut texts = vec![];
        let mut suspended = vec![];
        for e in fs::read_dir(&self.dir)? {
            let f = e?;
            let name = f.file_name();
            let name = name.to_string_lossy();
            if let Some(t) = Ticket::parse(&name) {
                let age = f
                    .metadata()?
                    .modified()?
                    .elapsed()
                    .unwrap_or_default()
                    .as_secs();
                if !trust.known.contains_key(&t.pin) || age > RETAIN {
                    self.remove(&t);
                    continue;
                }
                restored.jobs.push(t);
            } else if let Some(key) = parse_key(&name) {
                let Ok(data) = self.open(&name, RECORD_LIMIT) else {
                    continue;
                };
                let Ok(saved) = serde_json::from_slice::<Saved>(&data) else {
                    continue;
                };
                if !trust.known.contains_key(&key.0) || expired(saved.time) {
                    if let Record::Open(cp) = saved.record {
                        cp.discard(inbox)
                    }
                    let _ = fs::remove_file(f.path());
                    continue;
                }
                match saved.record {
                    Record::Text(text) => texts.push((saved.time, key, text)),
                    Record::Open(cp) => suspended.push((saved.time, key, cp.progress())),
                    Record::Closed(_) => {}
                }
            }
        }
        restored.jobs.sort_by_key(|t| t.stamp);
        // The last paused job is shown first. Directory enumeration order
        // differs between platforms, so restore the actual checkpoint order.
        suspended.sort_unstable();
        restored.suspended = suspended.into_iter().map(|(_, k, p)| (k, p)).collect();
        texts.sort_by_key(|(t, _, _)| *t);
        restored.texts = texts
            .into_iter()
            .map(|(_, key, text)| (key, text))
            .collect();
        Ok(restored)
    }
    pub fn cancel(&self, key: &Key, inbox: &Path) -> io::Result<()> {
        let _lock = self.gate.lock().unwrap();
        if let Some(Record::Open(cp)) = self.get_locked(key)? {
            self.store(key, Record::Closed(resume::FAILED))?;
            cp.discard(inbox);
        }
        Ok(())
    }
    pub fn purge(&self, scope: Scope<'_>, inbox: &Path) -> io::Result<()> {
        let _lock = self.gate.lock().unwrap();
        let mut result = Ok(());
        for entry in fs::read_dir(&self.dir)? {
            // Continue clearing other jobs even if one record is unreadable.
            if let Err(e) = entry.and_then(|f| self.purge_entry(f, scope, inbox)) {
                result = Err(e);
            }
        }
        result
    }
    fn purge_entry(&self, f: fs::DirEntry, scope: Scope<'_>, inbox: &Path) -> io::Result<()> {
        let name = f.file_name();
        let name = name.to_string_lossy();
        if Ticket::parse(&name).is_some_and(|t| scope.outgoing(&t.pin)) {
            if let Err(e) = fs::remove_file(f.path()) {
                if e.kind() != io::ErrorKind::NotFound {
                    return Err(e);
                }
            }
        } else if matches!(scope, Scope::Outgoing) {
            return Ok(());
        } else if let Some(key) = parse_key(&name).filter(|k| scope.incoming(&k.0)) {
            match self.get_locked(&key)? {
                Some(Record::Open(cp)) => {
                    self.store(&key, Record::Closed(resume::FAILED))?;
                    cp.discard(inbox)
                }
                Some(Record::Text(_)) => self.store(&key, Record::Closed(resume::DONE))?,
                _ => {}
            }
        }
        Ok(())
    }
    pub fn get(&self, key: &Key) -> io::Result<Option<Record>> {
        // Windows can reject replacement of a checkpoint while a reader
        // still has the previous file open. Share the writers' gate.
        let _lock = self.gate.lock().unwrap();
        self.get_locked(key)
    }
    fn get_locked(&self, key: &Key) -> io::Result<Option<Record>> {
        let bytes = match self.open(&incoming(key), RECORD_LIMIT) {
            Ok(d) => d,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let saved: Saved = serde_json::from_slice(&bytes)?;
        if expired(saved.time) {
            return Err(err("断点已过期"));
        }
        Ok(Some(saved.record))
    }
    // A cancel/disable may race the receiver's last checkpoint. Serialize
    // cancellation and publication so cancelled work cannot reappear on boot.
    pub fn put_active(&self, key: &Key, record: Record, cancelled: &AtomicBool) -> io::Result<()> {
        let _lock = self.gate.lock().unwrap();
        if cancelled.load(SeqCst) {
            return Err(err("已取消接收"));
        }
        self.store(key, record)
    }
    pub fn put(&self, key: &Key, record: Record) -> io::Result<()> {
        let _lock = self.gate.lock().unwrap();
        self.store(key, record)
    }
    fn store(&self, key: &Key, record: Record) -> io::Result<()> {
        let name = incoming(key);
        let sync = !matches!(record, Record::Open(_));
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = self.seal(&name, serde_json::to_vec(&Saved { time, record })?, sync)?;
        tmp.persist(self.dir.join(name))?;
        Ok(())
    }
}

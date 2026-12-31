//! Per-user storage. Never serialize OCR credentials into preferences or screenshots.
const UNAVAILABLE: &str = "无法访问系统凭据，请检查当前账户的权限。";

#[cfg(windows)]
mod platform {
    use super::UNAVAILABLE;
    use windows_sys::Win32::{
        Foundation::{GetLastError, ERROR_NOT_FOUND},
        Security::Credentials::*,
    };
    const TARGET: *const u16 = windows_sys::w!("Luma/DeepSeekOCR");

    pub fn read() -> Result<Option<String>, &'static str> {
        unsafe {
            let mut ptr = std::ptr::null_mut();
            if CredReadW(TARGET, CRED_TYPE_GENERIC, 0, &mut ptr) == 0 {
                return if GetLastError() == ERROR_NOT_FOUND {
                    Ok(None)
                } else {
                    Err(UNAVAILABLE)
                };
            }
            let credential = &*ptr;
            let result =
                if credential.CredentialBlob.is_null() || credential.CredentialBlobSize == 0 {
                    Err(UNAVAILABLE)
                } else {
                    let bytes = std::slice::from_raw_parts(
                        credential.CredentialBlob,
                        credential.CredentialBlobSize as usize,
                    );
                    std::str::from_utf8(bytes)
                        .map(|s| Some(s.to_owned()))
                        .map_err(|_| UNAVAILABLE)
                };
            CredFree(ptr.cast());
            result
        }
    }

    pub fn write(value: Option<&str>) -> Result<(), &'static str> {
        let ok = unsafe {
            if let Some(key) = value {
                let credential = CREDENTIALW {
                    Type: CRED_TYPE_GENERIC,
                    TargetName: TARGET.cast_mut(),
                    UserName: windows_sys::w!("DeepSeek").cast_mut(),
                    Persist: CRED_PERSIST_LOCAL_MACHINE,
                    CredentialBlob: key.as_ptr().cast_mut(),
                    CredentialBlobSize: key.len() as u32,
                    ..Default::default()
                };
                CredWriteW(&credential, 0) != 0
            } else {
                CredDeleteW(TARGET, CRED_TYPE_GENERIC, 0) != 0 || GetLastError() == ERROR_NOT_FOUND
            }
        };
        ok.then_some(()).ok_or(UNAVAILABLE)
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::UNAVAILABLE;
    use security_framework::passwords::*;
    const SERVICE: &str = "app.luma.capture.ocr";
    const ACCOUNT: &str = "DeepSeek";
    const NOT_FOUND: i32 = -25300;

    pub fn read() -> Result<Option<String>, &'static str> {
        match get_generic_password(SERVICE, ACCOUNT) {
            Ok(data) => String::from_utf8(data).map(Some).map_err(|_| UNAVAILABLE),
            Err(e) if e.code() == NOT_FOUND => Ok(None),
            Err(_) => Err(UNAVAILABLE),
        }
    }

    pub fn write(value: Option<&str>) -> Result<(), &'static str> {
        if let Some(key) = value {
            set_generic_password(SERVICE, ACCOUNT, key.as_bytes()).map_err(|_| UNAVAILABLE)
        } else {
            match delete_generic_password(SERVICE, ACCOUNT) {
                Ok(()) => Ok(()),
                Err(e) if e.code() == NOT_FOUND => Ok(()),
                Err(_) => Err(UNAVAILABLE),
            }
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    pub fn read() -> Result<Option<String>, &'static str> {
        Ok(None)
    }
    pub fn write(_: Option<&str>) -> Result<(), &'static str> {
        Err(super::UNAVAILABLE)
    }
}
pub(super) use platform::{read, write};

//! Unpackaged Win32 toasts. COM routes both warm and cold activation to
//! the registered UI process. Never pass a pointer through a window message.
use crate::windows_io::wide;
use luma_core::transfer::Arrival;
use std::{ffi::c_void, ptr::null_mut, sync::mpsc};
use windows::{
    core::{implement, IUnknown, Interface, Ref, Result, BOOL, GUID, HSTRING, PCWSTR},
    Data::Xml::Dom::XmlDocument,
    Win32::{System::Com::*, UI::Notifications::*},
    UI::Notifications::{ToastNotification, ToastNotificationManager, ToastNotifier},
};
use windows_sys::Win32::{
    Foundation::*,
    System::Registry::*,
    UI::{Shell::SetCurrentProcessExplicitAppUserModelID, WindowsAndMessaging::*},
};

const APP_ID: &str = "Luma.Capture";
const ACTIVATOR: GUID = GUID::from_u128(0x2f0b31c1_b263_430b_af1c_fdcabfebd5ce);
const LAUNCH: &str = "--transfer-notification";

pub enum Action {
    Inbox(String),
    Panel,
}
impl Action {
    fn parse(args: &str) -> Option<Self> {
        match args {
            "text" => Some(Self::Panel),
            _ => args
                .strip_prefix("files:")
                .map(|item| Self::Inbox(item.to_owned())),
        }
    }
}

#[derive(Clone)]
struct Target {
    hwnd: usize,
    send: mpsc::Sender<Action>,
}
#[implement(INotificationActivationCallback)]
struct Callback(Target);
impl INotificationActivationCallback_Impl for Callback_Impl {
    fn Activate(
        &self,
        id: &PCWSTR,
        args: &PCWSTR,
        _: *const NOTIFICATION_USER_INPUT_DATA,
        _: u32,
    ) -> Result<()> {
        unsafe {
            if id.is_null() || args.is_null() || id.to_string().ok().as_deref() != Some(APP_ID) {
                return Ok(());
            }
            if let Some(action) = args.to_string().ok().and_then(|s| Action::parse(&s)) {
                if self.0.send.send(action).is_ok() {
                    PostMessageW(self.0.hwnd as HWND, WM_NULL, 0, 0);
                }
            }
        }
        Ok(())
    }
}
#[implement(IClassFactory)]
struct Factory(Target);
impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> Result<()> {
        if iid.is_null() || out.is_null() {
            return Err(windows::Win32::Foundation::E_POINTER.into());
        }
        unsafe { *out = null_mut() };
        if !outer.is_null() {
            return Err(windows::Win32::Foundation::CLASS_E_NOAGGREGATION.into());
        }
        let callback: INotificationActivationCallback = Callback(self.0.clone()).into();
        unsafe { callback.query(iid, out).ok() }
    }
    fn LockServer(&self, _: BOOL) -> Result<()> {
        Ok(())
    }
}

unsafe fn register_value(key: &str, name: &str, value: &str) -> Option<()> {
    let data = wide(value);
    let status = RegSetKeyValueW(
        HKEY_CURRENT_USER,
        wide(key).as_ptr(),
        wide(name).as_ptr(),
        REG_SZ,
        data.as_ptr().cast(),
        (data.len() * 2) as u32,
    );
    (status == ERROR_SUCCESS).then_some(())
}

unsafe fn notifier() -> Option<ToastNotifier> {
    let exe = std::env::current_exe().ok()?;
    let clsid = format!("{{{ACTIVATOR:?}}}");
    let identity = format!(r"Software\Classes\AppUserModelId\{APP_ID}");
    register_value(
        &format!(r"Software\Classes\CLSID\{clsid}\LocalServer32"),
        "",
        &format!("\"{}\" {LAUNCH}", exe.to_str()?),
    )?;
    register_value(&identity, "DisplayName", "Luma")?;
    register_value(&identity, "CustomActivator", &clsid)?;
    ToastNotificationManager::CreateToastNotifierWithId(&APP_ID.into()).ok()
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
fn xml(event: &Arrival) -> String {
    let (title, body, launch) = match event {
        Arrival::Files { message, item } => (
            "快传 · 收到文件",
            message,
            format!("files:{}", item.as_deref().unwrap_or("")),
        ),
        Arrival::Text { message } => ("快传 · 收到文本", message, "text".into()),
    };
    format!(
        r#"<toast launch="{}"><visual><binding template="ToastGeneric"><text>{title}</text><text>{}</text></binding></visual><audio silent="true"/></toast>"#,
        escape(&launch),
        escape(body)
    )
}

pub struct Notifications {
    cookie: u32,
    clicks: mpsc::Receiver<Action>,
    sender: Option<ToastNotifier>,
}

impl Notifications {
    pub unsafe fn connect(hwnd: HWND) -> Option<Self> {
        let (send, clicks) = mpsc::channel();
        let factory: IClassFactory = Factory(Target {
            hwnd: hwnd as usize,
            send,
        })
        .into();
        let cookie = CoRegisterClassObject(
            &ACTIVATOR,
            &factory,
            CLSCTX_LOCAL_SERVER,
            REGCLS_MULTIPLEUSE,
        )
        .ok()?;
        Some(Self {
            cookie,
            clicks,
            sender: None,
        })
    }
    pub fn next(&self) -> Option<Action> {
        self.clicks.try_recv().ok()
    }
    pub fn show(&mut self, event: &Arrival) -> Option<()> {
        // Only register the per-user identity for actual receivers.
        if self.sender.is_none() {
            self.sender = unsafe { notifier() };
        }
        let document = XmlDocument::new().ok()?;
        document.LoadXml(&HSTRING::from(xml(event))).ok()?;
        let toast = ToastNotification::CreateToastNotification(&document).ok()?;
        self.sender.as_ref()?.Show(&toast).ok()
    }
}

impl Drop for Notifications {
    fn drop(&mut self) {
        unsafe {
            let _ = CoRevokeClassObject(self.cookie);
        }
    }
}

pub unsafe fn startup() -> bool {
    SetCurrentProcessExplicitAppUserModelID(wide(APP_ID).as_ptr());
    std::env::args_os().any(|arg| arg == LAUNCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicks_are_bound_to_the_original_batch() {
        let a = Arrival::Files {
            message: "已收到 · A & B (1).txt".into(),
            item: Some("A & B (1).txt".into()),
        };
        let b = Arrival::Files {
            message: "已收到 2 个项目".into(),
            item: None,
        };
        let text = Arrival::Text {
            message: "可直接粘贴".into(),
        };
        assert!(xml(&a).contains(r#"launch="files:A &amp; B (1).txt""#));
        assert!(xml(&b).contains(r#"launch="files:""#));
        assert!(xml(&text).contains(r#"launch="text""#));
        assert!(
            matches!(Action::parse("files:A & B (1).txt"),Some(Action::Inbox(item)) if item == "A & B (1).txt")
        );
        assert!(matches!(Action::parse("text"), Some(Action::Panel)));
        assert!(Action::parse("https://example.org").is_none());
        for bad in ["..", "../bad", r"C:\bad", "A:B", "nul"] {
            assert!(!luma_core::transfer::valid_received_name(bad));
        }
    }
}

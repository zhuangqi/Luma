use super::*;
use crate::editor::Recognition;
use luma_core::ocr::inline;
use luma_core::ocr::{key_source, set_key, KeySource};
use std::sync::mpsc::TryRecvError;

mod review;
pub(super) use review::{dialog_key, hide_for_capture, restore_after_capture};
const CONFIGURE: usize = 202;
const KEY_INPUT: i32 = 111;
const REMOVE: i32 = 113;

impl App {
    pub(super) unsafe fn configure_ocr(&self) {
        let source = match key_source(&self.lib.private) {
            Ok(source) => source,
            Err(error) => return message(self.hwnd(), error),
        };
        if DialogBoxParamW(
            GetModuleHandleW(null()),
            std::ptr::without_provenance(CONFIGURE),
            self.hwnd(),
            Some(configure),
            source as LPARAM,
        ) == -1
        {
            message(self.hwnd(), "无法打开 API Key 设置。");
        }
    }

    pub(super) unsafe fn start_ocr(&mut self, translate: bool) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        let Some((rgb, w, h)) = editor.shot.export(editor.model.area, &[]) else {
            message(self.overlay, "无法裁剪选区。");
            return;
        };
        let (tx, rx) = mpsc::channel();
        editor.ocr = Some(rx);
        let area = editor.model.area;
        editor.shimmer = crate::graphics::Shimmer::new(crate::graphics::rect(
            area.x as i32,
            area.y as i32,
            w as i32,
            h as i32,
        ));
        SetTimer(self.overlay, crate::graphics::SHIMMER, 32, None);
        SetCursor(LoadCursorW(null_mut(), IDC_ARROW));
        InvalidateRect(self.overlay, null(), 0);
        let private = self.lib.private.clone();
        let hwnd = self.hwnd() as usize;
        std::thread::spawn(move || {
            let result = if translate {
                inline::locate(rgb, w, h, &private).map(Recognition::Located)
            } else {
                luma_core::ocr::recognize(rgb, w, h, &private).map(Recognition::Text)
            };
            if tx.send(result).is_ok() {
                PostMessageW(hwnd as HWND, WM_NULL, 0, 0);
            }
        });
    }

    pub(super) unsafe fn poll_ocr(&mut self) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        let Some(rx) = &editor.ocr else { return };
        let result = match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("文字识别已中断。".into()),
            Ok(result) => result,
        };
        editor.ocr = None;
        // Re-enter the UI thread between requests so Escape during OCR
        // prevents the follow-up translation from ever being submitted.
        if let Ok(Recognition::Located(blocks)) = result {
            let (tx, rx) = mpsc::channel();
            editor.ocr = Some(rx);
            let hwnd = self.hwnd() as usize;
            let private = self.lib.private.clone();
            std::thread::spawn(move || {
                let result = inline::translate(blocks, &private).map(Recognition::Translated);
                if tx.send(result).is_ok() {
                    PostMessageW(hwnd as HWND, WM_NULL, 0, 0);
                }
            });
            return;
        }
        editor.shimmer = None;
        KillTimer(self.overlay, crate::graphics::SHIMMER);
        if let Ok(Recognition::Text(text)) = result {
            let preview = editor.shot.crop(editor.model.area);
            let screen = editor.screen;
            self.previous = null_mut();
            self.close_editor(false);
            if review::show(preview, text, screen, self.lib.private.clone()).is_null() {
                message(self.hwnd(), "无法显示识别结果。");
            }
            return;
        }
        editor.refresh_pointer(self.overlay);
        InvalidateRect(self.overlay, null(), 0);
        match result {
            Ok(Recognition::Translated(blocks)) => {
                if !editor.apply_translation(&blocks) {
                    message(self.overlay, "无法排版译文，请调整选区。");
                }
            }
            Err(error) => message(self.overlay, &error),
            _ => unreachable!(),
        }
    }
}

fn translate_async(
    hwnd: HWND,
    text: String,
    language: usize,
    private: PathBuf,
) -> mpsc::Receiver<Result<String, String>> {
    let (tx, rx) = mpsc::channel();
    let hwnd = hwnd as usize;
    std::thread::spawn(move || {
        let result = luma_core::ocr::translate(&text, language, &private);
        if tx.send(result).is_ok() {
            unsafe {
                PostMessageW(hwnd as HWND, WM_NULL, 0, 0);
            }
        }
    });
    rx
}

unsafe extern "system" fn configure(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> isize {
    match msg {
        WM_INITDIALOG => {
            let hint = match l {
                n if n == KeySource::Saved as LPARAM => {
                    "已保存在 Windows 凭据管理器。输入新密钥可替换。"
                }
                n if n == KeySource::External as LPARAM => {
                    "正在使用环境变量或 .env。这里保存的密钥将优先使用。"
                }
                _ => "输入 DeepSeek API Key，用于截图提取文字。",
            };
            SetDlgItemTextW(h, 110, wide(hint).as_ptr());
            SetDlgItemTextW(
                h,
                112,
                wide("保存到 Windows 凭据管理器，立即生效。").as_ptr(),
            );
            SetDlgItemTextW(h, IDOK, wide("保存").as_ptr());
            SetDlgItemTextW(h, IDCANCEL, wide("取消").as_ptr());
            SetDlgItemTextW(h, REMOVE, wide("移除密钥").as_ptr());
            if l != KeySource::Saved as LPARAM {
                ShowWindow(GetDlgItem(h, REMOVE), SW_HIDE);
            }
            SendDlgItemMessageW(h, KEY_INPUT, EM_SETLIMITTEXT, 1025, 0);
            SetFocus(GetDlgItem(h, KEY_INPUT));
            return 0;
        }
        WM_COMMAND => {
            let result = match w as u16 as i32 {
                IDOK => {
                    let mut buf = [0u16; 1026];
                    let n = GetDlgItemTextW(h, KEY_INPUT, buf.as_mut_ptr(), buf.len() as i32);
                    let key = String::from_utf16_lossy(&buf[..n as usize]);
                    set_key(Some(&key))
                }
                REMOVE => {
                    if MessageBoxW(
                        h,
                        wide("移除已保存的密钥？环境变量和 .env 中的配置仍然有效。").as_ptr(),
                        wide("DeepSeek API Key").as_ptr(),
                        MB_OKCANCEL | MB_DEFBUTTON2,
                    ) != IDOK
                    {
                        return 1;
                    }
                    set_key(None)
                }
                IDCANCEL => {
                    EndDialog(h, 0);
                    return 1;
                }
                _ => return 0,
            };
            match result {
                Ok(()) => {
                    EndDialog(h, 1);
                }
                Err(error) => message(h, error),
            }
        }
        WM_CLOSE => {
            EndDialog(h, 0);
        }
        _ => return 0,
    }
    1
}

#[cfg(test)]
#[test]
fn key_dialog_is_masked_and_never_prefills_saved_keys() {
    unsafe {
        for source in [KeySource::Missing, KeySource::External, KeySource::Saved] {
            let h = CreateDialogParamW(
                GetModuleHandleW(null()),
                std::ptr::without_provenance(CONFIGURE),
                null_mut(),
                Some(configure),
                source as LPARAM,
            );
            assert!(!h.is_null());
            let edit = GetDlgItem(h, KEY_INPUT);
            assert_ne!(GetWindowLongW(edit, GWL_STYLE) & ES_PASSWORD, 0);
            assert_eq!(GetWindowTextLengthW(edit), 0);
            let button = GetDlgItem(h, REMOVE);
            assert_eq!(
                GetWindowLongW(button, GWL_STYLE) as u32 & WS_VISIBLE != 0,
                source == KeySource::Saved
            );
            DestroyWindow(h);
        }
    }
}

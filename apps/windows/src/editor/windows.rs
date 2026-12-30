//! Snapshot top-level frames in Z order before the capture overlay is shown.
use luma_core::Rect;
use std::{collections::HashSet, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Dwm::*,
    System::Threading::GetCurrentProcessId,
    UI::WindowsAndMessaging::*,
};

pub(super) unsafe fn capture(screen: RECT) -> Vec<Rect> {
    let process = GetCurrentProcessId();
    let shell = GetShellWindow();
    let mut frames = Vec::new();
    let mut seen = HashSet::with_capacity(256);
    let mut next = GetTopWindow(null_mut());
    // Other processes can close or reorder windows during the walk. Bound it
    // even if new handles keep appearing, and fetch the successor up front.
    for _ in 0..4096 {
        let hwnd = next;
        if hwnd.is_null() || !seen.insert(hwnd) {
            break;
        }
        next = GetWindow(hwnd, GW_HWNDNEXT);
        if hwnd == shell {
            continue;
        }
        if let Some(rect) = window_frame(hwnd, process).and_then(|frame| on_screen(frame, screen)) {
            frames.push(rect);
            // No point on this display can hit a window below a full-screen one.
            if rect.w == (screen.right - screen.left) as f64
                && rect.h == (screen.bottom - screen.top) as f64
            {
                break;
            }
        }
    }
    frames
}

unsafe fn window_frame(hwnd: HWND, process: u32) -> Option<RECT> {
    if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
        return None;
    }
    let mut pid = 0;
    if GetWindowThreadProcessId(hwnd, &mut pid) == 0 || pid == process {
        return None;
    }
    // Owned dialogs, borderless apps and layered windows can all be targets.
    // Avoid asking other applications for titles or running hit-test handlers.
    let style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    let mut name = [0; 64];
    let len = GetClassNameA(hwnd, name.as_mut_ptr(), name.len() as i32);
    if len == 0 || is_overlay(style, &name[..len as usize]) {
        return None;
    }
    if style & WS_EX_LAYERED != 0 {
        let mut alpha = 0;
        let mut flags = 0;
        if GetLayeredWindowAttributes(hwnd, null_mut(), &mut alpha, &mut flags) != 0
            && flags & LWA_ALPHA != 0
            && alpha == 0
        {
            return None;
        }
    }
    let mut cloaked = 0u32;
    if DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED as u32,
        (&mut cloaked as *mut u32).cast(),
        size_of::<u32>() as u32,
    ) >= 0
        && cloaked != 0
    {
        return None;
    }
    let mut frame = RECT::default();
    if DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS as u32,
        (&mut frame as *mut RECT).cast(),
        size_of::<RECT>() as u32,
    ) < 0
        && GetWindowRect(hwnd, &mut frame) == 0
    {
        return None;
    }
    Some(frame)
}

fn is_overlay(style: u32, name: &[u8]) -> bool {
    let passive_tool = WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
    style & WS_EX_TRANSPARENT != 0
        || style & passive_tool == passive_tool
        || matches!(
            name,
            b"Progman"
                | b"WorkerW"
                | b"Shell_TrayWnd"
                | b"Shell_SecondaryTrayWnd"
                | b"TaskListThumbnailWnd"
                | b"tooltips_class32"
                | b"SysShadow"
                | b"#32768" // system popup menu
        )
}

// The host is PerMonitorV2. Clip in desktop pixels before translating the
// possibly negative monitor origin to the frozen image's top-left corner.
fn on_screen(frame: RECT, screen: RECT) -> Option<Rect> {
    let left = frame.left.max(screen.left) as f64;
    let top = frame.top.max(screen.top) as f64;
    let rect = Rect {
        x: left - screen.left as f64,
        y: top - screen.top as f64,
        w: frame.right.min(screen.right) as f64 - left,
        h: frame.bottom.min(screen.bottom) as f64 - top,
    };
    rect.valid().then_some(rect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_to_negative_origin_monitor_in_source_pixels() {
        let screen = RECT {
            left: -1920,
            top: -200,
            right: 0,
            bottom: 880,
        };
        let frame = RECT {
            left: -600,
            top: -250,
            right: 400,
            bottom: 340,
        };
        assert_eq!(
            on_screen(frame, screen),
            Some(Rect {
                x: 1320.,
                y: 0.,
                w: 600.,
                h: 540.
            })
        );
        assert_eq!(on_screen(RECT { left: 0, ..frame }, screen), None);
        assert_eq!(
            on_screen(
                RECT {
                    top: 879,
                    bottom: 1000,
                    ..frame
                },
                screen
            ),
            None
        );
    }

    #[test]
    fn ignore_shell_and_transient_layers_but_keep_dialogs_and_apps() {
        assert!(is_overlay(0, b"WorkerW"));
        assert!(is_overlay(WS_EX_TOPMOST, b"Shell_SecondaryTrayWnd"));
        assert!(is_overlay(0, b"tooltips_class32"));
        assert!(is_overlay(WS_EX_LAYERED | WS_EX_TRANSPARENT, b"Overlay"));
        assert!(is_overlay(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, b"Hint"));
        assert!(!is_overlay(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, b"#32770"));
        assert!(!is_overlay(WS_EX_LAYERED, b"Chrome_WidgetWin_1"));
        assert!(!is_overlay(
            WS_EX_NOREDIRECTIONBITMAP,
            b"ApplicationFrameWindow"
        ));
    }
}

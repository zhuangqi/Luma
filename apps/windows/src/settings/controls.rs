use super::*;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};

impl Settings {
    // msctls_hotkey32 adds a square non-client edge at creation. Keep it
    // only when high contrast delegates the entire field to Windows.
    pub unsafe fn sync_hotkey_frames(&self, high_contrast: bool) {
        for action in ACTIONS {
            let child = GetDlgItem(self.hwnd, action.control() as i32);
            let style = GetWindowLongW(child, GWL_EXSTYLE) as u32;
            if (style & WS_EX_CLIENTEDGE != 0) == high_contrast {
                continue;
            }
            let next = if high_contrast {
                style | WS_EX_CLIENTEDGE
            } else {
                style & !WS_EX_CLIENTEDGE
            };
            SetWindowLongW(child, GWL_EXSTYLE, next as i32);
            SetWindowPos(
                child,
                null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    pub unsafe fn control_message(
        &self,
        msg: u32,
        w: WPARAM,
        l: LPARAM,
        colors: WindowColors,
    ) -> Option<LRESULT> {
        if colors.high_contrast || l == 0 {
            return None;
        }
        if msg == WM_NOTIFY {
            let header = &*(l as *const NMHDR);
            let id = header.idFrom as u32;
            if header.code != NM_CUSTOMDRAW
                || !matches!(
                    id,
                    BORDER_COLOR
                        | INK_COLOR
                        | RESET_COLORS
                        | FOLDER
                        | INBOX_FOLDER
                        | OCR_KEY
                        | APPLY
                )
                || GetDlgItem(self.hwnd, id as i32) != header.hwndFrom
            {
                return None;
            }
            let draw = &*(l as *const NMCUSTOMDRAW);
            if draw.dwDrawStage != CDDS_PREPAINT {
                return None;
            }
            self.draw_button(
                id,
                draw.hdr.hwndFrom,
                draw.hdc,
                draw.rc,
                draw.uItemState,
                colors,
            );
            return Some(CDRF_SKIPDEFAULT as LRESULT);
        }
        let dc = w as HDC;
        let child = l as HWND;
        let enabled = IsWindowEnabled(child) != 0;
        let bg = match msg {
            WM_CTLCOLORBTN if GetDlgCtrlID(child) == APPLY as i32 => colors.background,
            WM_CTLCOLORSTATIC if is_toggle(GetDlgCtrlID(child) as u32) => colors.panel,
            WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC | WM_CTLCOLORLISTBOX => colors.control,
            _ => colors.panel,
        };
        SetTextColor(dc, bgr(if enabled { colors.ink } else { colors.disabled }));
        SetBkColor(dc, bgr(bg));
        SetDCBrushColor(dc, bgr(bg));
        Some(GetStockObject(DC_BRUSH) as LRESULT)
    }

    // Let the native buttons keep handling focus, access keys and checking.
    // Only draw their surfaces and labels using the same colors as the form.
    unsafe fn draw_button(
        &self,
        id: u32,
        child: HWND,
        dc: HDC,
        rect_client: RECT,
        state: u32,
        colors: WindowColors,
    ) {
        let p = |n| self.px(n);
        let hot = state & CDIS_HOT != 0;
        let pressed = state & CDIS_SELECTED != 0;
        let disabled = state & CDIS_DISABLED != 0;
        let show_focus = state & CDIS_FOCUS != 0
            && SendMessageW(child, WM_QUERYUISTATE, 0, 0) & UISF_HIDEFOCUS as isize == 0;
        let bounds = rect_client;
        let text_color = if disabled {
            colors.disabled
        } else {
            colors.ink
        };
        let mut title = [0u16; 64];
        let n = GetWindowTextW(child, title.as_mut_ptr(), title.len() as i32);
        let title = String::from_utf16_lossy(&title[..n.max(0) as usize]);
        let under = if id == APPLY || is_tab(id) {
            colors.background
        } else {
            colors.panel
        };
        crate::canvas::paint(dc, bounds, |canvas| {
            canvas.fill(bounds, under);
            let mut text_color = text_color;
            if is_tab(id) {
                let selected = id == self.page;
                let mut face = bounds;
                if show_focus {
                    canvas.rounded(bounds, colors.accent, p(7));
                    InflateRect(&mut face, -p(1), -p(1));
                }
                if selected || hot || pressed || show_focus {
                    canvas.rounded(face, colors.button(hot, pressed), p(6));
                }
                if selected {
                    canvas.rounded(
                        rect((bounds.right - p(20)) / 2, face.bottom - p(4), p(20), p(3)),
                        colors.accent,
                        p(2),
                    );
                }
                canvas.label(&self.font, &title, bounds, text_color, DT_CENTER);
            } else if is_toggle(id) {
                let checked = SendMessageW(child, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                let x = bounds.right - p(42);
                let y = (bounds.top + bounds.bottom - p(22)) / 2;
                let track = match (checked, pressed || hot, disabled) {
                    (_, _, true) => colors.rule,
                    (true, _, false) => colors.accent_fill(hot, pressed),
                    (false, true, false) => colors.disabled,
                    _ => colors.rule,
                };
                let mut rail = rect(x, y, p(42), p(22));
                if show_focus {
                    canvas.rounded(rail, colors.ink, p(11));
                    InflateRect(&mut rail, -p(1), -p(1));
                }
                canvas.rounded(rail, track, (rail.bottom - rail.top) / 2);
                let offset = if checked { p(23) } else { p(3) };
                canvas.rounded(
                    rect(x + offset, y + p(3), p(16), p(16)),
                    if checked || !colors.dark_frame() {
                        colors.background
                    } else {
                        colors.ink
                    },
                    p(8),
                );
            } else {
                let bg = if id == APPLY && !disabled {
                    text_color = colors.background;
                    colors.accent_fill(hot, pressed)
                } else {
                    colors.button(hot, pressed)
                };
                canvas.rounded(bounds, bg, p(6));
                canvas.label(&self.font, &title, bounds, text_color, DT_CENTER);
            }
        });
        if show_focus && !is_tab(id) && !is_toggle(id) {
            let mut focus = rect_client;
            InflateRect(&mut focus, -p(3), -p(3));
            DrawFocusRect(dc, &focus);
        }
    }
}

// These controls can ignore WM_CTLCOLOR for their face or text. Keep the
// real HWND responsible for editing, selection, focus and accessibility.
pub(super) unsafe extern "system" fn field_proc(
    child: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    if msg == WM_LBUTTONDOWN && (is_tab(id as u32) || is_toggle(id as u32)) {
        SendMessageW(
            child,
            WM_CHANGEUISTATE,
            (UIS_SET | (UISF_HIDEFOCUS << 16)) as usize,
            0,
        );
    }
    if matches!(msg, WM_PAINT | WM_PRINT | WM_PRINTCLIENT | WM_ERASEBKGND) {
        if let Some(Some(result)) = crate::host::with_settings(|settings, colors| {
            if colors.high_contrast {
                return None;
            }
            if msg == WM_ERASEBKGND {
                return Some(1);
            }
            let mut ps = PAINTSTRUCT::default();
            let dc = if msg == WM_PAINT {
                BeginPaint(child, &mut ps)
            } else {
                w as HDC
            };
            if !dc.is_null() {
                let saved = SaveDC(dc);
                settings.paint_field(child, id as u32, dc, colors);
                RestoreDC(dc, saved);
            }
            if msg == WM_PAINT {
                EndPaint(child, &ps);
            }
            Some(0)
        }) {
            return result;
        }
    }
    if msg == WM_NCDESTROY {
        RemoveWindowSubclass(child, Some(field_proc), id);
    }
    let result = DefSubclassProc(child, msg, w, l);
    if matches!(
        msg,
        WM_SETFOCUS
            | WM_KILLFOCUS
            | WM_ENABLE
            | WM_LBUTTONUP
            | WM_KEYDOWN
            | WM_KEYUP
            | WM_SYSKEYDOWN
            | WM_SYSKEYUP
            | WM_UPDATEUISTATE
            | BM_SETCHECK
            | CB_SETCURSEL
            | HKM_SETHOTKEY
    ) {
        InvalidateRect(child, null(), 0);
    }
    result
}

pub(super) unsafe fn shortcut_label(key: u32) -> String {
    let flags = key >> 8;
    let mut parts = Vec::with_capacity(4);
    for (flag, name) in [
        (HOTKEYF_CONTROL, "Ctrl"),
        (HOTKEYF_ALT, "Alt"),
        (HOTKEYF_SHIFT, "Shift"),
    ] {
        if flags & flag != 0 {
            parts.push(name);
        }
    }
    let vk = key & 255;
    let key_name;
    if vk != 0 {
        let scan = MapVirtualKeyW(vk, MAPVK_VK_TO_VSC);
        let bits = (scan << 16) | (u32::from(flags & HOTKEYF_EXT != 0) << 24);
        let mut buffer = [0u16; 64];
        let count = GetKeyNameTextW(bits as i32, buffer.as_mut_ptr(), buffer.len() as i32);
        key_name = if count > 0 {
            String::from_utf16_lossy(&buffer[..count as usize])
        } else {
            format!("VK {vk:02X}")
        };
        parts.push(&key_name);
    }
    if parts.is_empty() {
        "按下组合键".into()
    } else {
        parts.join(" + ")
    }
}

impl Settings {
    unsafe fn paint_field(&self, child: HWND, id: u32, dc: HDC, colors: WindowColors) {
        let p = |n| self.px(n);
        let mut bounds = RECT::default();
        GetClientRect(child, &mut bounds);
        let enabled = IsWindowEnabled(child) != 0;
        let focus = GetFocus() == child;
        if is_toggle(id) || is_tab(id) {
            let flags = SendMessageW(child, BM_GETSTATE, 0, 0) as u32;
            let mut state = if enabled { 0 } else { CDIS_DISABLED };
            if focus {
                state |= CDIS_FOCUS;
            }
            if flags & BST_HOT != 0 {
                state |= CDIS_HOT;
            }
            if flags & BST_PUSHED != 0 {
                state |= CDIS_SELECTED;
            }
            self.draw_button(id, child, dc, bounds, state, colors);
            return;
        }
        let ink = if enabled { colors.ink } else { colors.disabled };
        crate::canvas::paint(dc, bounds, |canvas| {
            let mut bounds = bounds;
            canvas.fill(bounds, colors.panel);
            if focus {
                canvas.rounded(bounds, colors.accent, p(7));
                InflateRect(&mut bounds, -p(1), -p(1));
            }
            canvas.rounded(bounds, colors.control, p(6));
            if is_hotkey(id) {
                let key = SendMessageW(child, HKM_GETHOTKEY, 0, 0) as u32;
                canvas.label(&self.font, &shortcut_label(key), bounds, ink, DT_CENTER);
            } else {
                let selected = SendMessageW(child, CB_GETCURSEL, 0, 0) as usize;
                canvas.chevron(bounds.right - p(14), bounds.bottom / 2, p(4), ink);
                bounds.left += p(10);
                bounds.right -= p(24);
                if let Some(name) = UNIT_NAMES.get(selected) {
                    canvas.label(&self.font, name, bounds, ink, DT_LEFT);
                }
            }
        });
    }
}

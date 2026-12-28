//! Paint the real Win32 windows off screen. No tray, network, global hotkey,
//! user preferences, background login registration, or desktop capture.
use super::*;
use crate::{
    graphics::{bgr, Surface},
    theme::WindowColors,
};

unsafe fn child_bounds(hwnd: HWND, child: HWND) -> RECT {
    assert!(!child.is_null());
    let mut bounds = RECT::default();
    GetWindowRect(child, &mut bounds);
    MapWindowPoints(null_mut(), hwnd, (&mut bounds as *mut RECT).cast(), 2);
    bounds
}

unsafe fn render_children(hwnd: HWND, dc: HDC) {
    let mut child = GetWindow(hwnd, GW_CHILD);
    while !child.is_null() {
        if GetWindowLongW(child, GWL_STYLE) as u32 & WS_VISIBLE == 0 {
            child = GetWindow(child, GW_HWNDNEXT);
            continue;
        }
        let bounds = child_bounds(hwnd, child);
        let save = SaveDC(dc);
        IntersectClipRect(dc, bounds.left, bounds.top, bounds.right, bounds.bottom);
        SetViewportOrgEx(dc, bounds.left, bounds.top, null_mut());
        SendMessageW(
            child,
            WM_PRINT,
            dc as usize,
            (PRF_CLIENT | PRF_NONCLIENT | PRF_ERASEBKGND | PRF_CHILDREN) as isize,
        );
        RestoreDC(dc, save);
        child = GetWindow(child, GW_HWNDNEXT);
    }
}

// A correct parent background can still leave native children white on
// dark, or draw black text on black. Sample the fill and the label separately.
unsafe fn check_fields(hwnd: HWND, dc: HDC, colors: WindowColors, page: u32, dpi: i32) {
    let p = |n| (n * dpi + 48) / 96;
    let toggles: &[u32] = match page {
        TAB_GENERAL => &[CAPTURE_ON, TRANSFER_ON, LOGIN],
        TAB_TRANSFER => &[DIRECT_ON, EDGE_ON],
        _ => &[],
    };
    for &id in toggles {
        let control = GetDlgItem(hwnd, id as i32);
        let bounds = child_bounds(hwnd, control);
        let checked = SendMessageW(control, BM_GETCHECK, 0, 0) != 0;
        let x = bounds.right - p(if checked { 33 } else { 13 });
        let track = GetPixel(dc, x, (bounds.top + bounds.bottom) / 2);
        assert_eq!(
            track,
            bgr(if checked { colors.ink } else { colors.rule }),
            "toggle {id}"
        );
    }
    let fields: &[u32] = match page {
        TAB_CAPTURE => &[KEY, UNITS],
        TAB_TRANSFER => &[PANEL_KEY, DIRECT_KEY],
        _ => &[],
    };
    for &id in fields {
        let bounds = child_bounds(hwnd, GetDlgItem(hwnd, id as i32));
        let x = |percent| bounds.left + (bounds.right - bounds.left) * percent / 100;
        let y = |percent| bounds.top + (bounds.bottom - bounds.top) * percent / 100;
        let sample = if id == UNITS { 65 } else { 8 };
        assert_eq!(
            GetPixel(dc, x(sample), y(50)),
            bgr(colors.control),
            "control {id} fill"
        );
        let (left, right) = match id {
            UNITS => (6, 60), // Exclude the chevron.
            _ => (15, 85),
        };
        let visible = (y(20)..y(80)).any(|row| {
            (x(left)..x(right)).any(|col| {
                // Tolerate antialiasing and the user's font rasterizer.
                let green = (GetPixel(dc, col, row) >> 8) & 255;
                if colors.dark_frame() {
                    green > 150
                } else {
                    green < 105
                }
            })
        });
        assert!(visible, "control {id} label missing or unreadable");
    }
}

unsafe fn write_preview(surface: &Surface, name: &str) {
    let Some(dir) = std::env::var_os("LUMA_TEST_IMAGES") else {
        return;
    };
    let (pixels, w, h) = surface
        .export(
            luma_core::Rect::from_corners(
                luma_core::Point::default(),
                luma_core::Point::new(surface.w as f64, surface.h as f64),
            ),
            &[],
        )
        .unwrap();
    let output = std::fs::File::create(PathBuf::from(dir).join(format!("{name}.png"))).unwrap();
    let mut encoder = png::Encoder::new(output, w, h);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixels)
        .unwrap();
}

#[test]
fn settings_and_drop_share_system_surfaces() {
    unsafe {
        let winrt = RoInitialize(RO_INIT_SINGLETHREADED).is_ok();
        InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_HOTKEY_CLASS | ICC_STANDARD_CLASSES,
        });
        let dir = std::env::temp_dir().join(format!("Luma-theme-test-{}", std::process::id()));
        let lib = Library {
            root: dir.clone(),
            private: dir,
        };
        let app = init(GetModuleHandleW(null()), lib).unwrap();
        let h = app.hwnd();
        let system = app.theme.colors;
        let menu = app.build_menu();
        assert_eq!(GetMenuItemID(menu, 0), START);
        assert_eq!(GetMenuItemID(menu, 2), FOLDER);
        DestroyMenu(menu);
        APP.with(|slot| *slot.borrow_mut() = Some(app));
        SendDlgItemMessageW(h, TRANSFER_ON as i32, BM_SETCHECK, 1, 0);
        for (dpi, suffix) in [(96, ""), (144, "-150"), (192, "-200")] {
            let px = |x| (x * dpi + 48) / 96;
            let mut bounds = RECT::default();
            GetClientRect(h, &mut bounds);
            let mut frame = RECT::default();
            GetWindowRect(h, &mut frame);
            frame.right += px(SETTINGS_WIDTH) - bounds.right;
            frame.bottom += px(SETTINGS_HEIGHT) - bounds.bottom;
            APP.with(|slot| {
                slot.borrow_mut()
                    .as_mut()
                    .unwrap()
                    .settings
                    .resize(dpi as u32, frame)
            });
            for (page, section) in [
                (TAB_GENERAL, "settings"),
                (TAB_CAPTURE, "capture"),
                (TAB_TRANSFER, "quick"),
            ] {
                SendMessageW(h, WM_COMMAND, page as usize, 0);
                GetClientRect(h, &mut bounds);
                let form = Surface::new(bounds.right, bounds.bottom).unwrap();
                for (name, colors) in [
                    ("light", WindowColors::new(0xffffff, 0, false)),
                    ("dark", WindowColors::new(0, 0xffffff, false)),
                    ("contrast", WindowColors::new(0x001526, 0xffe077, true)),
                    ("system", system),
                ] {
                    THEME_DIRTY.set(false);
                    let drop_image = APP.with(|slot| {
                        let mut guard = slot.borrow_mut();
                        let app = guard.as_mut().unwrap();
                        app.theme.colors = colors;
                        app.settings.paint(form.dc, colors);
                        app.drop_panel.render_fixture(colors, dpi)
                    });
                    render_children(h, form.dc);
                    for (image, outer, inner) in
                        [(&form, (8, 86), (28, 86)), (&drop_image, (6, 80), (32, 80))]
                    {
                        assert_eq!(
                            GetPixel(image.dc, px(outer.0), px(outer.1)),
                            bgr(colors.background),
                            "{name} background"
                        );
                        assert_eq!(
                            GetPixel(image.dc, px(inner.0), px(inner.1)),
                            bgr(colors.panel),
                            "{name} group"
                        );
                    }
                    if matches!(name, "dark" | "light") {
                        check_fields(h, form.dc, colors, page, dpi);
                    }
                    write_preview(&form, &format!("{section}-{name}{suffix}"));
                    if page == TAB_GENERAL {
                        write_preview(&drop_image, &format!("drop-{name}{suffix}"));
                    }
                }
            }
        }
        // A theme change must leave unsaved native input intact.
        let key = VK_F8 as usize | ((HOTKEYF_CONTROL | HOTKEYF_SHIFT) << 8) as usize;
        let send = |id: u32, msg, w| SendDlgItemMessageW(h, id as i32, msg, w, 0);
        send(KEY, HKM_SETHOTKEY, key);
        send(LOGIN, BM_SETCHECK, 1);
        send(UNITS, CB_SETCURSEL, 3);
        for event in [
            WM_THEMECHANGED,
            WM_SETTINGCHANGE,
            WM_SYSCOLORCHANGE,
            COLORS_CHANGED,
        ] {
            APP.with(|slot| {
                slot.borrow_mut().as_mut().unwrap().theme.colors =
                    WindowColors::new(0x123456, 0xabcdef, false);
            });
            SendMessageW(h, event, 0, 0);
            APP.with(|slot| assert_eq!(slot.borrow().as_ref().unwrap().theme.colors, system));
        }
        assert_eq!(send(KEY, HKM_GETHOTKEY, 0) as usize, key);
        assert_eq!(send(LOGIN, BM_GETCHECK, 0), 1);
        assert_eq!(send(UNITS, CB_GETCURSEL, 0), 3);
        let mut app = APP.with(|slot| slot.borrow_mut().take().unwrap());
        let dir = app.lib.private.clone();
        send(UNITS, CB_SETCURSEL, 0);
        assert!(app.settings.apply(&app.lib).unwrap());
        assert_eq!(
            app.settings.shortcut_label(Action::Panel).as_deref(),
            Some("Alt + Shift + S")
        );
        let menu = app.build_menu();
        assert_eq!(GetMenuItemID(menu, 0), START);
        assert_eq!(GetMenuItemID(menu, 1), quick_drop::OPEN);
        let folders = GetSubMenu(menu, 3);
        assert_eq!(GetMenuItemID(folders, 0), FOLDER);
        assert_eq!(GetMenuItemID(folders, 1), quick_drop::INBOX);
        DestroyMenu(menu);
        send(CAPTURE_ON, BM_SETCHECK, 0);
        send(DIRECT_ON, BM_SETCHECK, 0);
        send(EDGE_ON, BM_SETCHECK, 0);
        assert!(app.settings.apply(&app.lib).unwrap());
        assert!(app.settings.shortcut_label(Action::Direct).is_none());
        assert!(app.settings.shortcut_label(Action::Capture).is_none());
        let menu = app.build_menu();
        assert_eq!(GetMenuItemID(menu, 0), quick_drop::OPEN);
        assert_eq!(GetMenuItemID(menu, 2), quick_drop::INBOX);
        DestroyMenu(menu);
        send(TRANSFER_ON, BM_SETCHECK, 0);
        assert!(app.settings.apply(&app.lib).unwrap());
        assert!(app.settings.shortcut_label(Action::Panel).is_none());
        let menu = app.build_menu();
        assert_eq!(GetMenuItemCount(menu), 2);
        assert_eq!(GetMenuItemID(menu, 0), SETTINGS);
        assert_eq!(GetMenuItemID(menu, 1), QUIT);
        DestroyMenu(menu);
        app.command(START as usize);
        app.command(quick_drop::OPEN as usize);
        assert!(app.editor.is_none() && !app.preparing && !dir.join("Transfer").exists());
        std::fs::remove_file(dir.join("preferences")).unwrap();
        std::fs::remove_dir(dir).unwrap();
        DestroyWindow(app.drop_panel.hwnd);
        DestroyWindow(app.overlay);
        DestroyWindow(h);
        drop(app);
        if winrt {
            RoUninitialize()
        }
    }
}

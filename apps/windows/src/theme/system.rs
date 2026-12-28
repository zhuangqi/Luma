//! Listen on the Windows UI thread. Painting only borrows the cached palette.
use super::WindowColors;
use crate::{graphics::bgr, windows_io::wide};
use std::ptr::{null, null_mut};
use windows::{
    core::IInspectable,
    Foundation::TypedEventHandler,
    UI::ViewManagement::{UIColorType, UISettings},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    System::Registry::*,
    UI::{Accessibility::*, WindowsAndMessaging::*},
};

pub const COLORS_CHANGED: u32 = WM_APP + 23;

pub struct SystemTheme {
    settings: Option<UISettings>,
    subscription: Option<i64>,
    pub colors: WindowColors,
}

impl SystemTheme {
    pub unsafe fn new(hwnd: HWND) -> Self {
        let settings = UISettings::new().ok();
        let target = hwnd as usize;
        let subscription = settings.as_ref().and_then(|settings| {
            // Windows can notify on a worker thread. Never access App or GDI there.
            let handler = TypedEventHandler::<UISettings, IInspectable>::new(move |_, _| {
                PostMessageW(target as HWND, COLORS_CHANGED, 0, 0);
                Ok(())
            });
            settings.ColorValuesChanged(&handler).ok()
        });
        let colors = read_colors(settings.as_ref());
        set_frame(hwnd, colors);
        Self {
            settings,
            subscription,
            colors,
        }
    }

    pub unsafe fn refresh(&mut self, settings: HWND, drop_panel: HWND) {
        let next = read_colors(self.settings.as_ref());
        if self.colors == next {
            return;
        }
        self.colors = next;
        set_frame(settings, next);
        for window in [settings, drop_panel] {
            if !window.is_null() {
                RedrawWindow(
                    window,
                    null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN,
                );
            }
        }
    }
}

impl Drop for SystemTheme {
    fn drop(&mut self) {
        if let (Some(source), Some(token)) = (&self.settings, self.subscription) {
            let _ = source.RemoveColorValuesChanged(token);
        }
    }
}

unsafe fn set_frame(hwnd: HWND, colors: WindowColors) {
    // The standard caption belongs to DWM. An unsupported attribute on an
    // older Windows build leaves its system-managed caption intact.
    let dark = i32::from(colors.dark_frame());
    DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
        (&dark as *const i32).cast(),
        size_of::<i32>() as u32,
    );
}

unsafe fn read_colors(settings: Option<&UISettings>) -> WindowColors {
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    if SystemParametersInfoW(
        SPI_GETHIGHCONTRAST,
        contrast.cbSize,
        (&mut contrast as *mut HIGHCONTRASTW).cast(),
        0,
    ) != 0
        && contrast.dwFlags & HCF_HIGHCONTRASTON != 0
    {
        return WindowColors::new(
            bgr(GetSysColor(COLOR_WINDOW)),
            bgr(GetSysColor(COLOR_WINDOWTEXT)),
            true,
        );
    }
    if let Some(ui) = settings {
        let rgb = |kind| {
            ui.GetColorValue(kind)
                .ok()
                .map(|c| u32::from_be_bytes([0, c.R, c.G, c.B]))
        };
        if let (Some(bg), Some(fg)) = (rgb(UIColorType::Background), rgb(UIColorType::Foreground)) {
            if bg != fg {
                let mut colors = WindowColors::new(bg, fg, false);
                let dark = colors.dark_frame();
                if let Some(accent) = rgb(if dark {
                    UIColorType::AccentLight2
                } else {
                    UIColorType::AccentDark1
                }) {
                    // Keep contrast with the foreground used on filled buttons.
                    let level = super::brightness(accent);
                    if (dark && level > 145_000) || (!dark && level < 120_000) {
                        colors.accent = accent;
                    }
                }
                return colors;
            }
        }
    }
    // WinRT may be unavailable, for example on a restricted desktop.
    let mut light = 1u32;
    let mut size = size_of::<u32>() as u32;
    let result = RegGetValueW(
        HKEY_CURRENT_USER,
        wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize").as_ptr(),
        wide("AppsUseLightTheme").as_ptr(),
        RRF_RT_REG_DWORD,
        null_mut(),
        (&mut light as *mut u32).cast(),
        &mut size,
    );
    WindowColors::fallback(
        bgr(GetSysColor(COLOR_WINDOW)),
        bgr(GetSysColor(COLOR_WINDOWTEXT)),
        (result == ERROR_SUCCESS).then_some(light == 0),
    )
}

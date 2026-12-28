//! All colors here are RGB. Convert to Win32 COLORREF only at the GDI boundary.
#[cfg(windows)]
pub mod system;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowColors {
    pub background: u32,
    pub panel: u32,
    pub ink: u32,
    pub note: u32,
    pub rule: u32,
    pub control: u32,
    pub disabled: u32,
    pub accent: u32,
    pub ready: u32,
    pub waiting: u32,
    pub error: u32,
    pub high_contrast: bool,
}

// Parts per thousand let both panels use the same 3.5% foreground tint.
fn blend(bg: u32, fg: u32, amount: u32) -> u32 {
    let channel = |shift: u32| {
        let a = (bg >> shift) & 255;
        let b = (fg >> shift) & 255;
        ((a * (1000 - amount) + b * amount + 500) / 1000) << shift
    };
    channel(16) | channel(8) | channel(0)
}

fn brightness(color: u32) -> u32 {
    (color >> 16) * 299 + ((color >> 8) & 255) * 587 + (color & 255) * 114
}

impl WindowColors {
    pub fn new(background: u32, ink: u32, high_contrast: bool) -> Self {
        if high_contrast {
            // Preserve the user's exact contrast colors. Native controls retain
            // their own system brushes, focus cues, and disabled styling.
            return Self {
                background,
                panel: background,
                ink,
                note: ink,
                rule: ink,
                control: background,
                disabled: ink,
                accent: ink,
                ready: ink,
                waiting: ink,
                error: ink,
                high_contrast,
            };
        }
        let dark = brightness(background) < brightness(ink);
        let layer = |amount| blend(background, ink, amount);
        Self {
            background,
            panel: layer(35),
            ink,
            note: layer(680),
            rule: layer(110),
            control: layer(85),
            disabled: layer(490),
            accent: if dark { 0x65c5ff } else { 0x0067c0 },
            ready: if dark { 0x58cf94 } else { 0x138459 },
            waiting: if dark { 0xffb454 } else { 0xb45d00 },
            error: if dark { 0xff9991 } else { 0xa52e22 },
            high_contrast,
        }
    }

    // Classic GDI colors can stay light when the default app mode is dark.
    // Only use the app-mode preference when WinRT couldn't provide the pair.
    pub fn fallback(bg: u32, ink: u32, prefer_dark: Option<bool>) -> Self {
        if prefer_dark.is_some_and(|dark| dark != (brightness(bg) < brightness(ink))) {
            Self::new(ink, bg, false)
        } else {
            Self::new(bg, ink, false)
        }
    }

    pub fn dark_frame(&self) -> bool {
        !self.high_contrast && brightness(self.background) < brightness(self.ink)
    }

    pub fn accent_fill(&self, hot: bool, pressed: bool) -> u32 {
        if self.high_contrast {
            return self.ink;
        }
        blend(
            self.accent,
            self.ink,
            if pressed {
                220
            } else if hot {
                110
            } else {
                0
            },
        )
    }

    pub fn button(&self, hot: bool, pressed: bool) -> u32 {
        if self.high_contrast || !(hot || pressed) {
            self.control
        } else {
            blend(self.background, self.ink, if pressed { 195 } else { 135 })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_and_panel_follow_both_system_colors() {
        let light = WindowColors::new(0xffffff, 0, false);
        let dark = WindowColors::new(0, 0xffffff, false);
        assert!(!light.dark_frame() && dark.dark_frame());
        assert_eq!((light.background, light.panel), (0xffffff, 0xf6f6f6));
        assert_eq!((dark.background, dark.panel), (0, 0x090909));
        let tinted = WindowColors::new(0x102030, 0xf4fafc, false);
        assert_eq!(
            (tinted.background, tinted.ink, tinted.panel),
            (0x102030, 0xf4fafc, 0x182837)
        );
        for t in [light, dark, tinted] {
            assert_ne!(t.ink, t.background);
            assert_ne!(t.accent_fill(false, false), t.accent_fill(true, false));
            assert_ne!(t.note, t.panel);
            assert_ne!(t.rule, t.panel);
            assert_ne!(t.disabled, t.control);
            assert_ne!(t.button(true, false), t.button(false, false));
            assert_ne!(t.button(true, true), t.button(true, false));
        }
    }

    #[test]
    fn high_contrast_keeps_custom_system_pair() {
        let t = WindowColors::new(0x001526, 0xffe077, true);
        assert!(t.high_contrast && !t.dark_frame());
        assert_eq!(t.background, 0x001526);
        assert_eq!(t.ink, 0xffe077);
        assert_eq!(t.panel, t.background);
        assert_eq!(t.button(true, true), t.background);
        for label in [t.note, t.rule, t.disabled, t.error, t.waiting, t.ready] {
            assert_eq!(label, t.ink)
        }
    }

    #[test]
    fn classic_fallback_respects_explicit_app_preference_only() {
        let light = WindowColors::new(0xffffff, 0, false);
        let dark = WindowColors::new(0, 0xffffff, false);
        assert_eq!(WindowColors::fallback(0xffffff, 0, Some(true)), dark);
        assert_eq!(WindowColors::fallback(0, 0xffffff, Some(true)), dark);
        assert_eq!(WindowColors::fallback(0, 0xffffff, Some(false)), light);
        assert_eq!(WindowColors::fallback(0xffffff, 0, None), light);
    }
}

use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Capture,
    Panel,
    Direct,
}
pub const ACTIONS: [Action; 3] = [Action::Capture, Action::Panel, Action::Direct];

impl Action {
    pub fn control(self) -> u32 {
        match self {
            Action::Capture => KEY,
            Action::Panel => PANEL_KEY,
            Action::Direct => DIRECT_KEY,
        }
    }
    pub fn conflict(self) -> &'static str {
        match self {
            Action::Capture => "截图快捷键已被占用，请在「截图」中修改。",
            Action::Panel => "打开面板的快捷键已被占用，请在「快传」中修改。",
            Action::Direct => "剪贴板直发快捷键已被占用，请在「快传」中修改。",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Config {
    pub keys: [u32; 3],
    pub amount: u32,
    pub unit: u32,
    pub colors: Colors,
    pub capture: bool,
    pub transfer: bool,
    pub edge: bool,
    pub direct: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            keys: [
                VK_A as u32 | (HOTKEYF_ALT << 8),
                VK_S as u32 | ((HOTKEYF_SHIFT | HOTKEYF_ALT) << 8),
                VK_S as u32 | (HOTKEYF_ALT << 8),
            ],
            amount: 7,
            unit: 0,
            colors: Colors::default(),
            capture: true,
            transfer: false,
            edge: true,
            direct: true,
        }
    }
}

fn registration(key: u32) -> (u32, u32) {
    let flags = key >> 8;
    let mut mods = 0;
    for (flag, mask) in [
        (HOTKEYF_ALT, MOD_ALT),
        (HOTKEYF_SHIFT, MOD_SHIFT),
        (HOTKEYF_CONTROL, MOD_CONTROL),
    ] {
        if flags & flag != 0 {
            mods |= mask;
        }
    }
    (mods, key & 255)
}

pub(super) fn valid(key: u32) -> bool {
    let (mods, vk) = registration(key);
    mods & (MOD_CONTROL | MOD_ALT) != 0
        && vk != 0
        && !(mods == MOD_CONTROL
            && matches!(vk as u16, VK_C | VK_V | VK_A | VK_X | VK_Z | VK_S | VK_W))
}

impl Config {
    pub(super) fn load(lib: &Library) -> (Self, bool) {
        // Older versions wrote three or five values and two independent marker
        // files. Prefer the atomic preferences record once the user saves it.
        let dir = lib.private.join("Transfer");
        let mut config = Config::default();
        let txt = fs::read_to_string(lib.private.join("preferences")).unwrap_or_default();
        let mut fields = txt.split_whitespace().map(|v| v.parse::<u32>().ok());
        let first = fields.next().flatten().filter(|&key| valid(key));
        if let Some(key) = first {
            config.keys[0] = key;
        }
        if let Some(amount) = fields.next().flatten().filter(|n| (1..=9999).contains(n)) {
            config.amount = amount;
        }
        if let Some(unit) = fields.next().flatten().filter(|&n| n < 4) {
            config.unit = unit;
        }
        if let Some(border) = fields.next().flatten().filter(|&n| n <= 0xffffff) {
            config.colors.border = border;
        }
        if let Some(ink) = fields.next().flatten().filter(|&n| n <= 0xffffff) {
            config.colors.ink = ink;
        }
        if let Some(flags) = fields.next() {
            let flags = flags.unwrap_or(0);
            config.capture = flags & 1 != 0;
            config.transfer = flags & 2 != 0;
            config.edge = flags & 4 != 0;
            config.direct = flags & 8 != 0;
            for key in &mut config.keys[1..] {
                if let Some(saved) = fields.next().flatten().filter(|&k| valid(k)) {
                    *key = saved;
                }
            }
        } else {
            config.transfer = dir.join("enabled").is_file();
            config.edge = !dir.join("no-edge").is_file();
        }
        (config, first.is_some())
    }
    pub(super) fn save(self, lib: &Library) -> std::io::Result<()> {
        let flags = self.capture as u8
            | (self.transfer as u8) << 1
            | (self.edge as u8) << 2
            | (self.direct as u8) << 3;
        let [key, panel, direct] = self.keys;
        let Colors { border, ink } = self.colors;
        let (amount, unit) = (self.amount, self.unit);
        let pending = lib.private.join("preferences.tmp");
        fs::create_dir_all(&lib.private)?;
        fs::write(
            &pending,
            format!("{key} {amount} {unit} {border} {ink} {flags} {panel} {direct}"),
        )?;
        fs::rename(&pending, lib.private.join("preferences"))
    }
    pub fn ttl(self) -> u64 {
        if self.capture {
            self.amount as u64 * [0, 60, 3600, 86400][self.unit as usize]
        } else {
            0
        }
    }
    pub fn shortcut(self, action: Action) -> Option<u32> {
        let on = match action {
            Action::Capture => self.capture,
            Action::Panel => self.transfer,
            Action::Direct => self.transfer && self.direct,
        };
        on.then_some(self.keys[action as usize])
    }
    pub(super) fn validate(self) -> Result<(), &'static str> {
        let mut seen = Vec::with_capacity(3);
        for action in ACTIONS {
            if let Some(key) = self.shortcut(action) {
                if !valid(key) {
                    return Err("请使用含 Ctrl 或 Alt 的组合键，并避开 Ctrl+V 等常用快捷键。");
                }
                if seen.contains(&registration(key)) {
                    return Err("截图、打开快传面板和剪贴板直发需要使用不同的快捷键。");
                }
                seen.push(registration(key));
            }
        }
        Ok(())
    }
}

#[derive(Default, Clone, Copy)]
pub(super) struct Bindings([i32; 3]);
impl Bindings {
    pub fn action(&self, id: i32) -> Option<Action> {
        ACTIONS
            .into_iter()
            .find(|&a| id != 0 && self.0[a as usize] == id)
    }
    pub fn active(&self, action: Action) -> bool {
        self.0[action as usize] != 0
    }
    pub fn conflict(&self, config: Config) -> Option<Action> {
        ACTIONS
            .into_iter()
            .find(|&a| config.shortcut(a).is_some() && !self.active(a))
    }

    // Keep old keys registered until both registration and saving succeed.
    // If two actions trade shortcuts, reuse the matching registration.
    pub unsafe fn prepare(self, hwnd: HWND, old: Config, next: Config) -> Self {
        let mut new = Self::default();
        for action in ACTIONS {
            let Some(key) = next.shortcut(action) else {
                continue;
            };
            let (mods, vk) = registration(key);
            if ACTIONS
                .into_iter()
                .any(|a| new.active(a) && next.shortcut(a).map(registration) == Some((mods, vk)))
            {
                continue;
            }
            if let Some(existing) = ACTIONS
                .into_iter()
                .find(|&a| self.active(a) && old.shortcut(a).map(registration) == Some((mods, vk)))
            {
                let id = self.0[existing as usize];
                if !new.0.contains(&id) {
                    new.0[action as usize] = id;
                }
                continue;
            }
            let id = (1..=6)
                .find(|i| !self.0.contains(i) && !new.0.contains(i))
                .unwrap();
            // The window fixture must not take over the developer's desktop.
            if cfg!(test) || RegisterHotKey(hwnd, id, mods | MOD_NOREPEAT, vk) != 0 {
                new.0[action as usize] = id;
            }
        }
        new
    }
    pub unsafe fn release_except(self, hwnd: HWND, keep: Self) {
        for id in self.0 {
            if !cfg!(test) && id != 0 && !keep.0.contains(&id) {
                UnregisterHotKey(hwnd, id);
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_keep_legacy_choices_and_independent_switches() {
        let dir =
            std::env::temp_dir().join(format!("luma-feature-settings-{}", std::process::id()));
        let lib = Library {
            root: dir.clone(),
            private: dir.clone(),
        };
        fs::create_dir(&dir).unwrap();
        assert_eq!(Config::load(&lib), (Config::default(), false));
        fs::create_dir(dir.join("Transfer")).unwrap();
        for name in ["enabled", "no-edge"] {
            fs::write(dir.join("Transfer").join(name), b"1").unwrap();
        }
        let old_key = VK_F7 as u32 | (HOTKEYF_CONTROL << 8);
        fs::write(dir.join("preferences"), format!("{old_key} 29 3 227 334")).unwrap();
        let (mut config, loaded) = Config::load(&lib);
        assert!(loaded && config.capture && config.transfer && !config.edge && config.direct);
        assert_eq!(
            config.colors,
            Colors {
                border: 227,
                ink: 334
            }
        );
        assert_eq!(config.ttl(), 29 * 86400);
        assert_eq!(config.shortcut(Action::Capture), Some(old_key));
        config.capture = false;
        config.transfer = false;
        config.direct = false;
        config.edge = true;
        config.keys[1] = VK_J as u32 | (HOTKEYF_ALT << 8);
        config.save(&lib).unwrap();
        assert_eq!(Config::load(&lib), (config, true));
        assert_eq!(config.ttl(), 0);
        for a in ACTIONS {
            assert_eq!(config.shortcut(a), None);
        }
        config.transfer = true;
        config.save(&lib).unwrap();
        assert_eq!(Config::load(&lib), (config, true));
        assert_eq!(config.shortcut(Action::Panel), Some(config.keys[1]));
        assert_eq!(config.shortcut(Action::Direct), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn keys_are_unique_and_rebinding_keeps_independent_actions() {
        let all = Config {
            transfer: true,
            ..Config::default()
        };
        assert!(all.validate().is_ok());
        let first = unsafe { Bindings::default().prepare(null_mut(), Config::default(), all) };
        let mut swapped = all;
        swapped.keys.swap(0, 1);
        let changed = unsafe { first.prepare(null_mut(), all, swapped) };
        assert_eq!(changed.action(first.0[0]), Some(Action::Panel));
        assert_eq!(changed.action(first.0[1]), Some(Action::Capture));
        assert_eq!(changed.action(first.0[2]), Some(Action::Direct));
        let mut invalid = all;
        invalid.keys[2] = all.keys[1] | (HOTKEYF_EXT << 8);
        assert!(invalid.validate().is_err());
        let restored =
            unsafe { Bindings::default().prepare(null_mut(), Config::default(), invalid) };
        assert_eq!(restored.conflict(invalid), Some(Action::Direct));
        invalid.direct = false;
        assert!(invalid.validate().is_ok());
        assert_eq!(restored.conflict(invalid), None);
    }
}

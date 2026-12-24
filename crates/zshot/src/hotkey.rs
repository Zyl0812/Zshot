//! Hotkey values and their text form. Matching key events happens in the keyboard hook
//! (`native/platform_win32.cpp`).

use std::fmt;
use std::str::FromStr;

use crate::config::HotkeysConfig;

/// Modifier bits, equal to Win32 `MOD_*`.
pub const MOD_ALT: u32 = 1;
pub const MOD_CTRL: u32 = 2;
pub const MOD_SHIFT: u32 = 4;
pub const MOD_WIN: u32 = 8;

const MODIFIERS: [(u32, &str); 4] = [
    (MOD_CTRL, "Ctrl"),
    (MOD_ALT, "Alt"),
    (MOD_SHIFT, "Shift"),
    (MOD_WIN, "Win"),
];

/// Keys that are neither a digit, a letter nor F1..F24.
const NAMED_KEYS: [(u32, &str); 16] = [
    (0x08, "Backspace"),
    (0x09, "Tab"),
    (0x0D, "Enter"),
    (0x1B, "Esc"),
    (0x20, "Space"),
    (0x21, "PageUp"),
    (0x22, "PageDown"),
    (0x23, "End"),
    (0x24, "Home"),
    (0x25, "Left"),
    (0x26, "Up"),
    (0x27, "Right"),
    (0x28, "Down"),
    (0x2C, "PrtSc"),
    (0x2D, "Insert"),
    (0x2E, "Delete"),
];

/// A key combination: `MOD_*` bits plus a virtual key code. Laid out as the hook expects it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hotkey {
    pub modifiers: u32,
    pub vk: u32,
}

impl Hotkey {
    pub const fn new(modifiers: u32, vk: u32) -> Self {
        Self { modifiers, vk }
    }

    /// Decodes the payload of a hotkey-recorded event: modifiers in bits 16..20, key below.
    pub fn from_packed(packed: u64) -> Self {
        Self::new((packed >> 16) as u32 & 0xF, packed as u32 & 0xFFFF)
    }
}

/// Written as `Ctrl+Alt+Shift+Win+<key>`.
impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (bit, name) in MODIFIERS {
            if self.modifiers & bit != 0 {
                write!(f, "{name}+")?;
            }
        }
        match self.vk {
            vk @ (0x30..=0x39 | 0x41..=0x5A) => write!(f, "{}", vk as u8 as char),
            vk @ 0x70..=0x87 => write!(f, "F{}", vk - 0x6F),
            vk => f.write_str(
                NAMED_KEYS
                    .iter()
                    .find(|key| key.0 == vk)
                    .map_or("?", |key| key.1),
            ),
        }
    }
}

/// Case-insensitive and tolerant of spaces around `+`.
impl FromStr for Hotkey {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let mut modifiers = 0;
        let mut vk = None;
        for part in text
            .split('+')
            .map(str::trim)
            .filter(|part| !part.is_empty())
        {
            let part = if part.eq_ignore_ascii_case("control") {
                "Ctrl"
            } else {
                part
            };
            match MODIFIERS.iter().find(|m| m.1.eq_ignore_ascii_case(part)) {
                Some((bit, _)) => modifiers |= bit,
                None => vk = vk_from_name(part),
            }
        }
        vk.map(|vk| Self::new(modifiers, vk)).ok_or(())
    }
}

fn vk_from_name(name: &str) -> Option<u32> {
    if let [key] = name.as_bytes() {
        return key
            .is_ascii_alphanumeric()
            .then(|| key.to_ascii_uppercase().into());
    }
    if let Some(n) = name
        .strip_prefix(['F', 'f'])
        .and_then(|n| n.parse::<u32>().ok())
    {
        return (1..=24).contains(&n).then(|| 0x6F + n);
    }
    NAMED_KEYS
        .iter()
        .find(|key| key.1.eq_ignore_ascii_case(name))
        .map(|key| key.0)
}

/// The active combination of every action. Laid out as the hook expects it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotkeyBindings {
    pub region: Hotkey,
    pub copy_only: Hotkey,
    pub fullscreen: Hotkey,
}

impl Default for HotkeyBindings {
    fn default() -> Self {
        Self {
            region: Hotkey::new(MOD_CTRL | MOD_ALT, b'A' as u32),
            copy_only: Hotkey::new(MOD_CTRL | MOD_ALT, b'W' as u32),
            fullscreen: Hotkey::new(0, 0x2C),
        }
    }
}

/// An entry that does not parse keeps its default, so a typo never disables screenshots.
impl From<&HotkeysConfig> for HotkeyBindings {
    fn from(stored: &HotkeysConfig) -> Self {
        let defaults = Self::default();
        Self {
            region: stored.region.parse().unwrap_or(defaults.region),
            copy_only: stored.copy_only.parse().unwrap_or(defaults.copy_only),
            fullscreen: stored.fullscreen.parse().unwrap_or(defaults.fullscreen),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_default_config() {
        assert_eq!(
            HotkeyBindings::from(&HotkeysConfig::default()),
            HotkeyBindings::default()
        );
    }

    #[test]
    fn every_bindable_key_round_trips() {
        let keys = NAMED_KEYS.iter().map(|key| key.0);
        for vk in keys
            .chain(0x30..=0x39)
            .chain(0x41..=0x5A)
            .chain(0x70..=0x87)
        {
            for modifiers in 0..16 {
                let hotkey = Hotkey::new(modifiers, vk);
                assert_eq!(hotkey.to_string().parse(), Ok(hotkey), "{hotkey}");
            }
        }
        assert_eq!(Hotkey::new(15, 0x87).to_string(), "Ctrl+Alt+Shift+Win+F24");
    }

    #[test]
    fn parsing_is_tolerant_but_rejects_unknown_keys() {
        let expected = Hotkey::new(MOD_CTRL | MOD_ALT, b'A' as u32);
        assert_eq!("control + ALT + a".parse(), Ok(expected));
        for bad in ["", "Ctrl", "Ctrl+Nonsense", "F25", "F0", "?"] {
            assert!(bad.parse::<Hotkey>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn typos_fall_back_per_action() {
        let bindings = HotkeyBindings::from(&HotkeysConfig {
            region: "Ctrl+Nonsense".into(),
            copy_only: String::new(),
            fullscreen: "Shift+F5".into(),
        });
        let expected = HotkeyBindings {
            fullscreen: Hotkey::new(MOD_SHIFT, 0x74),
            ..Default::default()
        };
        assert_eq!(bindings, expected);
    }

    #[test]
    fn recorded_payload_is_unpacked() {
        let packed = (u64::from(MOD_CTRL | MOD_WIN) << 16) | 0x53;
        assert_eq!(
            Hotkey::from_packed(packed),
            Hotkey::new(MOD_CTRL | MOD_WIN, 0x53)
        );
    }
}

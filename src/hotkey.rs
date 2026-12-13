use serde::{Deserialize, Serialize};

/// Represents a global keyboard shortcut specification.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct HotkeySpec {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    /// Windows Virtual-Key code (VK_*)
    pub vk: u32,
    /// Human-readable key label (e.g., "P", "1", "F1", "Right")
    pub key_name: String,
}

impl HotkeySpec {
    pub fn new(ctrl: bool, alt: bool, shift: bool, win: bool, vk: u32, key_name: impl Into<String>) -> Self {
        Self {
            ctrl,
            alt,
            shift,
            win,
            vk,
            key_name: key_name.into(),
        }
    }

    pub fn display_string(&self) -> String {
        let mut parts = Vec::with_capacity(5);
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.win {
            parts.push("Win");
        }
        parts.push(&self.key_name);
        parts.join(" + ")
    }

    /// Win32 RegisterHotKey modifier bitmask (MOD_ALT=1, MOD_CONTROL=2, MOD_SHIFT=4, MOD_WIN=8, MOD_NOREPEAT=0x4000)
    pub fn win32_modifiers(&self) -> u32 {
        let mut mods = 0x4000u32; // MOD_NOREPEAT
        if self.alt {
            mods |= 0x0001;
        }
        if self.ctrl {
            mods |= 0x0002;
        }
        if self.shift {
            mods |= 0x0004;
        }
        if self.win {
            mods |= 0x0008;
        }
        mods
    }

    /// Convert a GPUI keystroke into a HotkeySpec if it's a valid non-modifier key.
    pub fn from_gpui_keystroke(ks: &gpui::Keystroke) -> Option<Self> {
        let key_lower = ks.key.to_lowercase();
        // Ignore pure modifier presses
        if matches!(
            key_lower.as_str(),
            "control" | "ctrl" | "alt" | "shift" | "platform" | "meta" | "super" | "win" | "capslock"
        ) {
            return None;
        }

        let (vk, name) = gpui_key_to_vk(&key_lower)?;
        // Require at least one modifier OR a function key F1..F24 so normal typing isn't hijacked
        let has_mod = ks.modifiers.control || ks.modifiers.alt || ks.modifiers.shift || ks.modifiers.platform;
        let is_function_key = (0x70..=0x87).contains(&vk);
        if !has_mod && !is_function_key {
            return None;
        }

        Some(Self {
            ctrl: ks.modifiers.control,
            alt: ks.modifiers.alt,
            shift: ks.modifiers.shift,
            win: ks.modifiers.platform,
            vk,
            key_name: name,
        })
    }
}

/// Map GPUI key string to Win32 Virtual-Key code and clean display name.
pub fn gpui_key_to_vk(key: &str) -> Option<(u32, String)> {
    // Single ASCII alphanumeric
    if key.len() == 1 {
        let ch = key.chars().next()?;
        if ch.is_ascii_alphabetic() {
            let upper = ch.to_ascii_uppercase();
            return Some((upper as u32, upper.to_string()));
        }
        if ch.is_ascii_digit() {
            return Some((ch as u32, ch.to_string()));
        }
        let mapped = match ch {
            '-' => (0xBD, "-"),
            '=' => (0xBB, "="),
            '[' => (0xDB, "["),
            ']' => (0xDD, "]"),
            '\\' => (0xDC, "\\"),
            ';' => (0xBA, ";"),
            '\'' => (0xDE, "'"),
            ',' => (0xBC, ","),
            '.' => (0xBE, "."),
            '/' => (0xBF, "/"),
            '`' => (0xC0, "`"),
            _ => return None,
        };
        return Some((mapped.0, mapped.1.to_string()));
    }

    // Function keys F1..F24
    if let Some(rest) = key.strip_prefix('f') {
        if let Ok(num) = rest.parse::<u32>() {
            if (1..=24).contains(&num) {
                return Some((0x70 + (num - 1), format!("F{num}")));
            }
        }
    }

    let mapped = match key {
        "left" => (0x25, "Left"),
        "up" => (0x26, "Up"),
        "right" => (0x27, "Right"),
        "down" => (0x28, "Down"),
        "home" => (0x24, "Home"),
        "end" => (0x23, "End"),
        "pageup" => (0x21, "PgUp"),
        "pagedown" => (0x22, "PgDn"),
        "insert" => (0x2D, "Ins"),
        "delete" => (0x2E, "Del"),
        "space" => (0x20, "Space"),
        "tab" => (0x09, "Tab"),
        "enter" => (0x0D, "Enter"),
        "backspace" => (0x08, "Backspace"),
        "pause" => (0x13, "Pause"),
        "numpad0" => (0x60, "Num0"),
        "numpad1" => (0x61, "Num1"),
        "numpad2" => (0x62, "Num2"),
        "numpad3" => (0x63, "Num3"),
        "numpad4" => (0x64, "Num4"),
        "numpad5" => (0x65, "Num5"),
        "numpad6" => (0x66, "Num6"),
        "numpad7" => (0x67, "Num7"),
        "numpad8" => (0x68, "Num8"),
        "numpad9" => (0x69, "Num9"),
        "numpadadd" | "add" => (0x6B, "Num+"),
        "numpadsubtract" | "subtract" => (0x6D, "Num-"),
        "numpadmultiply" | "multiply" => (0x6A, "Num*"),
        "numpaddivide" | "divide" => (0x6F, "Num/"),
        _ => return None,
    };
    Some((mapped.0, mapped.1.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_display_and_modifiers() {
        let hk = HotkeySpec::new(true, true, false, false, 0x50, "P");
        assert_eq!(hk.display_string(), "Ctrl + Alt + P");
        assert_eq!(hk.win32_modifiers(), 0x4000 | 0x0002 | 0x0001);
    }

    #[test]
    fn test_vk_mapping() {
        assert_eq!(gpui_key_to_vk("f12"), Some((0x7B, "F12".to_string())));
        assert_eq!(gpui_key_to_vk("p"), Some((0x50, "P".to_string())));
        assert_eq!(gpui_key_to_vk("right"), Some((0x27, "Right".to_string())));
    }
}

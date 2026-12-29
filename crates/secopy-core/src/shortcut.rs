// SPDX-License-Identifier: GPL-3.0-or-later

use std::fmt;

/// Default global hotkey used to toggle the Quick-Search popup.
pub const DEFAULT_QUICK_SEARCH_SHORTCUT: &str = "Super+Shift+V";

/// Parsed, normalized representation of a global keyboard shortcut (e.g. `Super+Shift+V`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HotkeySpec {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub super_key: bool,
    /// Canonical key name (`"A"`..`"Z"`, `"0"`..`"9"`, `"F1"`..`"F12"`, `"Space"`, etc.).
    pub key: String,
}

impl Default for HotkeySpec {
    fn default() -> Self {
        Self {
            ctrl: false,
            alt: false,
            shift: true,
            super_key: true,
            key: "V".to_string(),
        }
    }
}

impl HotkeySpec {
    /// Parses a user-supplied shortcut string in any common syntax:
    /// - Human format: `"Super+Shift+V"`, `"Ctrl+Alt+V"`
    /// - GNOME GTK accelerator: `"<Super><Shift>v"`, `"<Control><Alt>v"`
    /// - XDG Portal trigger: `"LOGO+SHIFT+v"`, `"CTRL+ALT+v"`
    ///
    /// Requires at least one modifier key and exactly one primary key.
    pub fn parse(input: &str) -> Result<Self, String> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err("Shortcut cannot be empty (e.g. Super+Shift+V).".to_string());
        }

        let tokens = tokenize_shortcut(trimmed);
        if tokens.is_empty() {
            return Err("Shortcut cannot be empty (e.g. Super+Shift+V).".to_string());
        }

        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut super_key = false;
        let mut primary_key: Option<String> = None;

        for raw in tokens {
            let lower = raw.to_ascii_lowercase();
            match lower.as_str() {
                "ctrl" | "control" | "primary" => ctrl = true,
                "alt" | "mod1" => alt = true,
                "shift" => shift = true,
                "super" | "meta" | "logo" | "win" | "cmd" | "command" | "mod4" => {
                    super_key = true;
                }
                _ => {
                    if primary_key.is_some() {
                        return Err(format!(
                            "Shortcut must contain only one primary key (unexpected '{raw}')."
                        ));
                    }
                    let normalized = normalize_primary_key(&raw).ok_or_else(|| {
                        format!(
                            "Unsupported key '{raw}'. Use A-Z, 0-9, F1-F12, Space, Tab, or Enter."
                        )
                    })?;
                    primary_key = Some(normalized);
                }
            }
        }

        if !(ctrl || alt || shift || super_key) {
            return Err(
                "Shortcut must include at least one modifier (Super, Ctrl, Alt, or Shift)."
                    .to_string(),
            );
        }

        let key = primary_key.ok_or_else(|| {
            "Shortcut is missing a primary key (e.g. V in Super+Shift+V).".to_string()
        })?;

        Ok(Self {
            ctrl,
            alt,
            shift,
            super_key,
            key,
        })
    }

    /// Parses `input` or falls back to [`HotkeySpec::default()`] (`Super+Shift+V`).
    #[must_use]
    pub fn parse_or_default(input: &str) -> Self {
        Self::parse(input).unwrap_or_default()
    }

    /// Canonical human-readable string (e.g. `"Super+Shift+V"`).
    #[must_use]
    pub fn to_display_string(&self) -> String {
        let mut parts: Vec<&str> = Vec::with_capacity(5);
        if self.super_key {
            parts.push("Super");
        }
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        parts.push(&self.key);
        parts.join("+")
    }

    /// GNOME `gsettings` / GTK accelerator format (e.g. `"<Super><Shift>v"`, `"<Control><Alt>v"`).
    #[must_use]
    pub fn to_gnome_binding(&self) -> String {
        let mut out = String::new();
        if self.super_key {
            out.push_str("<Super>");
        }
        if self.ctrl {
            out.push_str("<Control>");
        }
        if self.alt {
            out.push_str("<Alt>");
        }
        if self.shift {
            out.push_str("<Shift>");
        }
        out.push_str(&self.gnome_key_name());
        out
    }

    /// XDG Desktop Portal `GlobalShortcuts` trigger syntax (e.g. `"LOGO+SHIFT+v"`, `"CTRL+ALT+v"`).
    #[must_use]
    pub fn to_xdg_portal_trigger(&self) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(5);
        if self.super_key {
            parts.push("LOGO".to_string());
        }
        if self.ctrl {
            parts.push("CTRL".to_string());
        }
        if self.alt {
            parts.push("ALT".to_string());
        }
        if self.shift {
            parts.push("SHIFT".to_string());
        }
        parts.push(self.xdg_key_name());
        parts.join("+")
    }

    /// X11 keysym value for resolving the active keyboard layout keycode via `x11rb`.
    #[must_use]
    pub fn x11_keysym(&self) -> Option<u32> {
        let bytes = self.key.as_bytes();
        if bytes.len() == 1 {
            let b = bytes[0];
            if b.is_ascii_uppercase() {
                return Some(u32::from(b.to_ascii_lowercase()));
            }
            if b.is_ascii_digit() {
                return Some(u32::from(b));
            }
        }
        match self.key.as_str() {
            "Space" => Some(0x0020),
            "Tab" => Some(0xff09),
            "Return" => Some(0xff0d),
            "Backspace" => Some(0xff08),
            "Insert" => Some(0xff63),
            "Home" => Some(0xff50),
            "End" => Some(0xff57),
            "PageUp" => Some(0xff55),
            "PageDown" => Some(0xff56),
            "Slash" => Some(0x002f),
            "Grave" => Some(0x0060),
            "Minus" => Some(0x002d),
            "Equal" => Some(0x003d),
            "F1" => Some(0xffbe),
            "F2" => Some(0xffbf),
            "F3" => Some(0xffc0),
            "F4" => Some(0xffc1),
            "F5" => Some(0xffc2),
            "F6" => Some(0xffc3),
            "F7" => Some(0xffc4),
            "F8" => Some(0xffc5),
            "F9" => Some(0xffc6),
            "F10" => Some(0xffc7),
            "F11" => Some(0xffc8),
            "F12" => Some(0xffc9),
            _ => None,
        }
    }

    fn gnome_key_name(&self) -> String {
        if self.key.len() == 1 && self.key.as_bytes()[0].is_ascii_alphabetic() {
            return self.key.to_ascii_lowercase();
        }
        match self.key.as_str() {
            "Space" => "space".to_string(),
            "Slash" => "slash".to_string(),
            "Grave" => "grave".to_string(),
            "Minus" => "minus".to_string(),
            "Equal" => "equal".to_string(),
            "PageUp" => "Page_Up".to_string(),
            "PageDown" => "Page_Down".to_string(),
            "Backspace" => "BackSpace".to_string(),
            other => other.to_string(),
        }
    }

    fn xdg_key_name(&self) -> String {
        self.gnome_key_name()
    }
}

impl fmt::Display for HotkeySpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_display_string())
    }
}

fn tokenize_shortcut(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for ch in input.chars() {
        match ch {
            '+' | '<' | '>' | ' ' | '\t' => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(ch),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn normalize_primary_key(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() == 1 {
        let ch = trimmed.chars().next()?;
        if ch.is_ascii_alphabetic() {
            return Some(ch.to_ascii_uppercase().to_string());
        }
        if ch.is_ascii_digit() {
            return Some(ch.to_string());
        }
        return match ch {
            '/' => Some("Slash".to_string()),
            '`' => Some("Grave".to_string()),
            '-' => Some("Minus".to_string()),
            '=' => Some("Equal".to_string()),
            _ => None,
        };
    }

    let lower = trimmed.to_ascii_lowercase();
    if let Some(num_str) = lower.strip_prefix('f') {
        if let Ok(n) = num_str.parse::<u8>() {
            if (1..=12).contains(&n) {
                return Some(format!("F{n}"));
            }
        }
    }

    let canonical = match lower.as_str() {
        "space" => "Space",
        "tab" => "Tab",
        "return" | "enter" => "Return",
        "backspace" => "Backspace",
        "insert" | "ins" => "Insert",
        "home" => "Home",
        "end" => "End",
        "pageup" | "page_up" | "pgup" => "PageUp",
        "pagedown" | "page_down" | "pgdn" => "PageDown",
        "slash" => "Slash",
        "grave" | "backtick" => "Grave",
        "minus" => "Minus",
        "equal" => "Equal",
        _ => return None,
    };
    Some(canonical.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_human_gnome_and_xdg_formats() {
        let a = HotkeySpec::parse("Super+Shift+V").unwrap();
        let b = HotkeySpec::parse("<Super><Shift>v").unwrap();
        let c = HotkeySpec::parse("LOGO+SHIFT+v").unwrap();

        assert_eq!(a, b);
        assert_eq!(b, c);
        assert_eq!(a.to_display_string(), "Super+Shift+V");
        assert_eq!(a.to_gnome_binding(), "<Super><Shift>v");
        assert_eq!(a.to_xdg_portal_trigger(), "LOGO+SHIFT+v");
        assert_eq!(a.x11_keysym(), Some(u32::from(b'v')));
    }

    #[test]
    fn parses_ctrl_alt_and_special_keys() {
        let spec = HotkeySpec::parse("ctrl + alt + space").unwrap();
        assert_eq!(spec.to_display_string(), "Ctrl+Alt+Space");
        assert_eq!(spec.to_gnome_binding(), "<Control><Alt>space");
        assert_eq!(spec.to_xdg_portal_trigger(), "CTRL+ALT+space");
        assert_eq!(spec.x11_keysym(), Some(0x0020));

        let fn_key = HotkeySpec::parse("Alt+F12").unwrap();
        assert_eq!(fn_key.to_display_string(), "Alt+F12");
        assert_eq!(fn_key.to_gnome_binding(), "<Alt>F12");
        assert_eq!(fn_key.x11_keysym(), Some(0xffc9));
    }

    #[test]
    fn rejects_invalid_or_unmodified_shortcuts() {
        assert!(HotkeySpec::parse("").is_err());
        assert!(HotkeySpec::parse("V").is_err());
        assert!(HotkeySpec::parse("Super+Shift").is_err());
        assert!(HotkeySpec::parse("Ctrl+A+B").is_err());
        assert!(HotkeySpec::parse("Ctrl+UnknownKey").is_err());
    }
}

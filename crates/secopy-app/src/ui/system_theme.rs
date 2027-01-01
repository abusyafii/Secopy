// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::{OnceLock, RwLock};

use tracing::debug;

/// Cached desktop appearance (dark/light preference + RGB accent color).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemAppearance {
    pub is_dark: bool,
    pub accent_rgb: (u8, u8, u8),
}

impl Default for SystemAppearance {
    fn default() -> Self {
        Self {
            is_dark: true,
            accent_rgb: (0x10, 0xB9, 0x81),
        }
    }
}

impl SystemAppearance {
    #[must_use]
    pub fn hex_accent(self) -> String {
        let (r, g, b) = self.accent_rgb;
        format!("#{r:02X}{g:02X}{b:02X}")
    }
}

static CACHED_APPEARANCE: OnceLock<RwLock<SystemAppearance>> = OnceLock::new();

/// Returns the cached OS appearance with zero subprocess overhead (safe inside `view()`).
#[must_use]
pub fn current() -> SystemAppearance {
    let lock = CACHED_APPEARANCE.get_or_init(|| RwLock::new(detect_system_appearance()));
    lock.read().map(|g| *g).unwrap_or_default()
}

/// Re-reads the active desktop color scheme and accent color and updates the cache.
pub fn refresh() -> SystemAppearance {
    let fresh = detect_system_appearance();
    debug!(
        is_dark = fresh.is_dark,
        accent = %fresh.hex_accent(),
        "refreshed system appearance"
    );
    if let Some(lock) = CACHED_APPEARANCE.get() {
        if let Ok(mut guard) = lock.write() {
            *guard = fresh;
        }
    } else {
        let _ = CACHED_APPEARANCE.set(RwLock::new(fresh));
    }
    fresh
}

fn detect_system_appearance() -> SystemAppearance {
    #[cfg(target_os = "linux")]
    {
        detect_linux_appearance()
    }
    #[cfg(not(target_os = "linux"))]
    {
        SystemAppearance::default()
    }
}

#[cfg(target_os = "linux")]
fn detect_linux_appearance() -> SystemAppearance {
    let portal_scheme = read_portal_color_scheme();
    let gnome_scheme = read_gsettings("color-scheme");
    let gtk_theme = read_gsettings("gtk-theme");

    let is_dark = portal_scheme
        .or_else(|| gnome_scheme.as_deref().and_then(parse_gnome_color_scheme))
        .or_else(|| gtk_theme.as_deref().and_then(infer_dark_from_theme_name))
        .or_else(read_gtk_ini_dark)
        .or_else(read_kde_dark)
        .unwrap_or(true);

    let fallback_accent = if is_dark {
        (0x10, 0xB9, 0x81)
    } else {
        (0x05, 0x96, 0x69)
    };

    let accent_rgb = read_portal_accent_color()
        .or_else(|| {
            read_gsettings("accent-color")
                .as_deref()
                .and_then(parse_gnome_accent_name)
        })
        .or_else(|| gtk_theme.as_deref().and_then(parse_yaru_gtk_theme_accent))
        .or_else(read_kde_accent_color)
        .unwrap_or(fallback_accent);

    SystemAppearance {
        is_dark,
        accent_rgb,
    }
}

#[cfg(target_os = "linux")]
fn read_gsettings(key: &str) -> Option<String> {
    let output = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", key])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let val = String::from_utf8_lossy(&output.stdout)
        .trim()
        .trim_matches('\'')
        .trim_matches('"')
        .to_string();
    if val.is_empty() {
        None
    } else {
        Some(val)
    }
}

#[cfg(target_os = "linux")]
fn read_portal_setting(key: &str) -> Option<String> {
    let output = std::process::Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--dest",
            "org.freedesktop.portal.Desktop",
            "--object-path",
            "/org/freedesktop/portal/desktop",
            "--method",
            "org.freedesktop.portal.Settings.Read",
            "org.freedesktop.appearance",
            key,
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(target_os = "linux")]
fn read_portal_color_scheme() -> Option<bool> {
    let raw = read_portal_setting("color-scheme")?;
    parse_portal_color_scheme(&raw)
}

#[cfg(target_os = "linux")]
fn read_portal_accent_color() -> Option<(u8, u8, u8)> {
    let raw = read_portal_setting("accent-color")?;
    parse_portal_accent_rgb(&raw)
}

#[cfg(target_os = "linux")]
fn read_gtk_ini_dark() -> Option<bool> {
    let home = std::env::var_os("HOME")?;
    for rel in [
        ".config/gtk-4.0/settings.ini",
        ".config/gtk-3.0/settings.ini",
    ] {
        let path = std::path::Path::new(&home).join(rel);
        let Ok(content) = std::fs::read_to_string(path) else {
            continue;
        };
        for line in content.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("gtk-application-prefer-dark-theme") {
                if let Some((_, val)) = rest.split_once('=') {
                    let v = val.trim().to_ascii_lowercase();
                    if matches!(v.as_str(), "1" | "true" | "yes") {
                        return Some(true);
                    }
                    if matches!(v.as_str(), "0" | "false" | "no") {
                        return Some(false);
                    }
                }
            }
            if let Some(rest) = trimmed.strip_prefix("gtk-theme-name") {
                if let Some((_, val)) = rest.split_once('=') {
                    if let Some(is_dark) = infer_dark_from_theme_name(val.trim()) {
                        return Some(is_dark);
                    }
                }
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn read_kde_dark() -> Option<bool> {
    let home = std::env::var_os("HOME")?;
    let content =
        std::fs::read_to_string(std::path::Path::new(&home).join(".config/kdeglobals")).ok()?;
    for line in content.lines() {
        if let Some(val) = line.trim().strip_prefix("ColorScheme=") {
            return Some(val.to_ascii_lowercase().contains("dark"));
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn read_kde_accent_color() -> Option<(u8, u8, u8)> {
    let home = std::env::var_os("HOME")?;
    let content =
        std::fs::read_to_string(std::path::Path::new(&home).join(".config/kdeglobals")).ok()?;
    parse_kdeglobals_accent(&content)
}

#[cfg(any(target_os = "linux", test))]
fn parse_portal_color_scheme(raw: &str) -> Option<bool> {
    if raw.contains("uint32 1") || raw.contains("<1>") {
        Some(true)
    } else if raw.contains("uint32 2") || raw.contains("<2>") {
        Some(false)
    } else {
        None
    }
}

#[cfg(any(target_os = "linux", test))]
fn parse_portal_accent_rgb(raw: &str) -> Option<(u8, u8, u8)> {
    // Matches gdbus output like `(<(0.207843, 0.517647, 0.894118)>,)`
    let inner = raw.split('(').nth(2)?.split(')').next()?;
    let nums: Vec<f64> = inner
        .split(',')
        .filter_map(|part| part.trim().parse::<f64>().ok())
        .collect();
    if nums.len() != 3 {
        return None;
    }
    if !nums
        .iter()
        .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
    {
        return None;
    }
    let to_u8 = |v: f64| (v * 255.0).round().clamp(0.0, 255.0) as u8;
    Some((to_u8(nums[0]), to_u8(nums[1]), to_u8(nums[2])))
}

#[cfg(any(target_os = "linux", test))]
fn parse_gnome_color_scheme(val: &str) -> Option<bool> {
    match val.trim().to_ascii_lowercase().as_str() {
        "prefer-dark" => Some(true),
        "prefer-light" => Some(false),
        _ => None,
    }
}

#[cfg(any(target_os = "linux", test))]
fn infer_dark_from_theme_name(theme_name: &str) -> Option<bool> {
    let lower = theme_name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if lower.ends_with("-dark") || lower.contains("dark") {
        Some(true)
    } else {
        Some(false)
    }
}

#[cfg(any(target_os = "linux", test))]
fn parse_gnome_accent_name(name: &str) -> Option<(u8, u8, u8)> {
    match name.trim().to_ascii_lowercase().as_str() {
        "blue" => Some((0x35, 0x84, 0xE4)),
        "teal" => Some((0x21, 0x90, 0xA4)),
        "green" => Some((0x3A, 0x94, 0x4A)),
        "yellow" => Some((0xC8, 0x88, 0x00)),
        "orange" => Some((0xED, 0x5B, 0x00)),
        "red" => Some((0xE6, 0x2D, 0x42)),
        "pink" => Some((0xD5, 0x61, 0x99)),
        "purple" => Some((0x91, 0x41, 0xAC)),
        "slate" => Some((0x6F, 0x83, 0x96)),
        _ => None,
    }
}

#[cfg(any(target_os = "linux", test))]
fn parse_yaru_gtk_theme_accent(theme_name: &str) -> Option<(u8, u8, u8)> {
    let lower = theme_name.trim().to_ascii_lowercase();
    if !lower.starts_with("yaru") {
        return None;
    }
    let stripped = lower.trim_end_matches("-dark").trim_end_matches("-light");
    match stripped {
        "yaru" => Some((0xE9, 0x54, 0x20)),               // Ubuntu Orange
        "yaru-bark" => Some((0x78, 0x78, 0x59)),          // Bark
        "yaru-sage" => Some((0x65, 0x7B, 0x69)),          // Sage
        "yaru-olive" => Some((0x4B, 0x85, 0x01)),         // Olive
        "yaru-viridian" => Some((0x03, 0x87, 0x5B)),      // Viridian
        "yaru-prussiangreen" => Some((0x30, 0x82, 0x80)), // Prussian Green
        "yaru-blue" => Some((0x00, 0x73, 0xE5)),          // Blue
        "yaru-purple" => Some((0x77, 0x64, 0xD8)),        // Purple
        "yaru-magenta" => Some((0xB3, 0x4C, 0xB3)),       // Magenta
        "yaru-red" => Some((0xDA, 0x34, 0x50)),           // Red
        "yaru-wartybrown" => Some((0xB3, 0x91, 0x69)),    // Warty Brown
        _ => None,
    }
}

#[cfg(any(target_os = "linux", test))]
fn parse_kdeglobals_accent(content: &str) -> Option<(u8, u8, u8)> {
    let parse_csv = |raw: &str| -> Option<(u8, u8, u8)> {
        let nums: Vec<u8> = raw
            .split(',')
            .filter_map(|p| p.trim().parse::<u8>().ok())
            .collect();
        if nums.len() == 3 {
            Some((nums[0], nums[1], nums[2]))
        } else {
            None
        }
    };

    let mut in_selection = false;
    let mut selection_bg: Option<(u8, u8, u8)> = None;

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_selection = trimmed == "[Colors:Selection]";
            continue;
        }
        if let Some(val) = trimmed.strip_prefix("AccentColor=") {
            if let Some(rgb) = parse_csv(val) {
                return Some(rgb);
            }
        }
        if in_selection {
            if let Some(val) = trimmed.strip_prefix("BackgroundNormal=") {
                selection_bg = parse_csv(val);
            }
        }
    }

    selection_bg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_portal_accent_and_scheme() {
        assert_eq!(parse_portal_color_scheme("(<uint32 1>,)"), Some(true));
        assert_eq!(parse_portal_color_scheme("(<uint32 2>,)"), Some(false));
        assert_eq!(parse_portal_color_scheme("(<uint32 0>,)"), None);
        assert_eq!(
            parse_portal_accent_rgb("(<(0.207843, 0.517647, 0.894118)>,)"),
            Some((53, 132, 228))
        );
    }

    #[test]
    fn parses_ubuntu_yaru_and_gnome_accents() {
        assert_eq!(
            parse_yaru_gtk_theme_accent("Yaru-blue-dark"),
            Some((0x00, 0x73, 0xE5))
        );
        assert_eq!(
            parse_yaru_gtk_theme_accent("Yaru-dark"),
            Some((0xE9, 0x54, 0x20))
        );
        assert_eq!(parse_gnome_accent_name("purple"), Some((0x91, 0x41, 0xAC)));
        assert_eq!(infer_dark_from_theme_name("Yaru-purple-dark"), Some(true));
        assert_eq!(infer_dark_from_theme_name("Yaru"), Some(false));
    }

    #[test]
    fn parses_kdeglobals_accent_color() {
        let cfg =
            "[General]\nAccentColor=61,174,233\n[Colors:Selection]\nBackgroundNormal=10,20,30\n";
        assert_eq!(parse_kdeglobals_accent(cfg), Some((61, 174, 233)));
    }
}

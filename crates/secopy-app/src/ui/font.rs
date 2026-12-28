// SPDX-License-Identifier: GPL-3.0-or-later

use iced::Font;
use tracing::info;

/// Resolves the active desktop environment's UI font so Secopy matches native apps.
#[must_use]
pub fn resolve_system_font() -> Font {
    if let Some(family) = detect_system_font_family() {
        info!(font = %family, "using system UI font");
        let leaked: &'static str = Box::leak(family.into_boxed_str());
        Font::with_name(leaked)
    } else {
        Font::DEFAULT
    }
}

#[allow(clippy::unnecessary_wraps)]
fn detect_system_font_family() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        if let Some(gnome_font) = read_gnome_interface_font() {
            return Some(gnome_font);
        }
        if let Some(fc_font) =
            read_fontconfig_family("system-ui").or_else(|| read_fontconfig_family("sans-serif"))
        {
            return Some(fc_font);
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        Some("SF Pro Text".to_string())
    }
    #[cfg(target_os = "windows")]
    {
        Some("Segoe UI".to_string())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

#[cfg(target_os = "linux")]
fn read_gnome_interface_font() -> Option<String> {
    let output = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "font-name"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&output.stdout);
    parse_pango_font_family(&raw)
}

#[cfg(target_os = "linux")]
fn read_fontconfig_family(alias: &str) -> Option<String> {
    let output = std::process::Command::new("fc-match")
        .args(["-f", "%{family}", alias])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let family = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if family.is_empty() {
        None
    } else {
        Some(family)
    }
}

/// Extracts the clean family name from a Pango/GNOME font string like `'Ubuntu 11'` or `'Inter Variable Medium 10'`.
#[cfg(any(target_os = "linux", test))]
fn parse_pango_font_family(raw: &str) -> Option<String> {
    let stripped = raw.trim().trim_matches('\'').trim_matches('"').trim();
    if stripped.is_empty() {
        return None;
    }

    let mut parts: Vec<&str> = stripped.split_whitespace().collect();
    while let Some(last) = parts.last() {
        let is_size = last.parse::<f32>().is_ok();
        let is_style = matches!(
            last.to_ascii_lowercase().as_str(),
            "regular"
                | "medium"
                | "bold"
                | "semibold"
                | "light"
                | "italic"
                | "oblique"
                | "book"
                | "condensed"
        );
        if (is_size || is_style) && parts.len() > 1 {
            parts.pop();
        } else {
            break;
        }
    }

    let family = parts.join(" ");
    if family.is_empty() {
        None
    } else {
        Some(family)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gnome_pango_font_strings() {
        assert_eq!(
            parse_pango_font_family("'Ubuntu 11'").as_deref(),
            Some("Ubuntu")
        );
        assert_eq!(
            parse_pango_font_family("'Cantarell Medium 10'").as_deref(),
            Some("Cantarell")
        );
        assert_eq!(
            parse_pango_font_family("'Noto Sans Regular 10.5'").as_deref(),
            Some("Noto Sans")
        );
    }
}

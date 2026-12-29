// SPDX-License-Identifier: GPL-3.0-or-later

use chrono::Local;
use rand::RngCore;

/// Built-in quick text transformations for clipboard items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextTransform {
    Trim,
    Uppercase,
    Lowercase,
    SingleLine,
    PrettyJson,
    StripUrlTracking,
}

impl TextTransform {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Trim => "Trim",
            Self::Uppercase => "UPPER",
            Self::Lowercase => "lower",
            Self::SingleLine => "1-Line",
            Self::PrettyJson => "JSON",
            Self::StripUrlTracking => "Clean URL",
        }
    }
}

/// Applies a [`TextTransform`] to `input`, returning an error message if the input is not valid
/// for the requested transform (for example, invalid JSON).
pub fn apply_transform(input: &str, transform: TextTransform) -> Result<String, String> {
    match transform {
        TextTransform::Trim => {
            let lines: Vec<&str> = input.trim().lines().map(str::trim_end).collect();
            Ok(lines.join("\n"))
        }
        TextTransform::Uppercase => Ok(input.to_uppercase()),
        TextTransform::Lowercase => Ok(input.to_lowercase()),
        TextTransform::SingleLine => Ok(input.split_whitespace().collect::<Vec<_>>().join(" ")),
        TextTransform::PrettyJson => {
            let value: serde_json::Value =
                serde_json::from_str(input.trim()).map_err(|err| format!("Invalid JSON: {err}"))?;
            serde_json::to_string_pretty(&value)
                .map_err(|err| format!("Failed to format JSON: {err}"))
        }
        TextTransform::StripUrlTracking => Ok(strip_url_tracking_params(input)),
    }
}

const TRACKING_PARAMS: &[&str] = &[
    "fbclid", "gclid", "dclid", "gbraid", "wbraid", "msclkid", "mc_cid", "mc_eid", "igshid", "si",
    "ref", "ref_src", "ref_url", "spm", "_hsenc", "_hsmi", "vero_id",
];

fn is_tracking_param(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.starts_with("utm_") || TRACKING_PARAMS.contains(&lower.as_str())
}

fn strip_url_tracking_params(input: &str) -> String {
    let trimmed = input.trim();
    let Some(q_idx) = trimmed.find('?') else {
        return trimmed.to_string();
    };

    let (base, rest) = trimmed.split_at(q_idx);
    let after_q = &rest[1..];
    let (query, fragment) = match after_q.find('#') {
        Some(f_idx) => (&after_q[..f_idx], Some(&after_q[f_idx..])),
        None => (after_q, None),
    };

    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .filter(|pair| {
            let key = pair.split('=').next().unwrap_or(pair);
            !is_tracking_param(key)
        })
        .collect();

    let mut out = String::from(base);
    if !kept.is_empty() {
        out.push('?');
        out.push_str(&kept.join("&"));
    }
    if let Some(frag) = fragment {
        out.push_str(frag);
    }
    out
}

const SNIPPET_TOKENS: &[&str] = &[
    "{{date}}",
    "{{time}}",
    "{{datetime}}",
    "{{isodate}}",
    "{{uuid}}",
];

/// Returns `true` if `input` contains at least one supported dynamic snippet placeholder.
#[must_use]
pub fn has_snippet_placeholders(input: &str) -> bool {
    SNIPPET_TOKENS.iter().any(|tok| input.contains(tok))
}

/// Expands dynamic placeholders (`{{date}}`, `{{time}}`, `{{datetime}}`, `{{isodate}}`, `{{uuid}}`)
/// inside `input`. Returns `(expanded_text, changed)`.
#[must_use]
pub fn expand_snippet_placeholders(input: &str) -> (String, bool) {
    if !has_snippet_placeholders(input) {
        return (input.to_string(), false);
    }

    let now = Local::now();
    let mut out = input
        .replace("{{date}}", &now.format("%Y-%m-%d").to_string())
        .replace("{{time}}", &now.format("%H:%M:%S").to_string())
        .replace("{{datetime}}", &now.format("%Y-%m-%d %H:%M:%S").to_string())
        .replace("{{isodate}}", &now.to_rfc3339());

    // Generate a fresh RFC 4122 v4 UUID for each `{{uuid}}` occurrence.
    while let Some(pos) = out.find("{{uuid}}") {
        let uuid = generate_uuid_v4();
        out.replace_range(pos..pos + "{{uuid}}".len(), &uuid);
    }

    let changed = out != input;
    (out, changed)
}

fn generate_uuid_v4() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;

    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3],
        bytes[4], bytes[5],
        bytes[6], bytes[7],
        bytes[8], bytes[9],
        bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transforms_text_and_json_and_urls() {
        assert_eq!(
            apply_transform("  hello   \n  world  \n", TextTransform::Trim).unwrap(),
            "hello\n  world"
        );
        assert_eq!(
            apply_transform("hello\n  world\t!", TextTransform::SingleLine).unwrap(),
            "hello world !"
        );
        assert_eq!(
            apply_transform("Secopy", TextTransform::Uppercase).unwrap(),
            "SECOPY"
        );
        assert_eq!(
            apply_transform("Secopy", TextTransform::Lowercase).unwrap(),
            "secopy"
        );
        assert_eq!(
            apply_transform(r#"{"b":2,"a":1}"#, TextTransform::PrettyJson).unwrap(),
            "{\n  \"a\": 1,\n  \"b\": 2\n}"
        );
        assert!(apply_transform("{not json", TextTransform::PrettyJson).is_err());

        assert_eq!(
            apply_transform(
                "https://example.com/post?id=42&utm_source=twitter&fbclid=abc#top",
                TextTransform::StripUrlTracking
            )
            .unwrap(),
            "https://example.com/post?id=42#top"
        );
        assert_eq!(
            apply_transform(
                "https://example.com/?utm_medium=email",
                TextTransform::StripUrlTracking
            )
            .unwrap(),
            "https://example.com/"
        );
    }

    #[test]
    fn expands_dynamic_snippet_placeholders() {
        let template = "Report {{date}} ({{time}}) id={{uuid}} / {{uuid}}";
        assert!(has_snippet_placeholders(template));
        let (expanded, changed) = expand_snippet_placeholders(template);
        assert!(changed);
        assert!(!expanded.contains("{{date}}"));
        assert!(!expanded.contains("{{time}}"));
        assert!(!expanded.contains("{{uuid}}"));

        let parts: Vec<&str> = expanded.split(" / ").collect();
        assert_eq!(parts.len(), 2);
        let id1 = parts[0].rsplit("id=").next().unwrap();
        let id2 = parts[1];
        assert_eq!(id1.len(), 36);
        assert_eq!(id2.len(), 36);
        assert_ne!(id1, id2);
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::OnceLock;

use regex::Regex;
use secopy_core::ClipboardContent;

/// Result returned when clipboard text matches a sensitive credential heuristic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SensitiveMatch {
    pub reason: &'static str,
}

/// High-precision heuristic detector for secrets, tokens, keys, and passwords.
#[derive(Debug, Clone, Default)]
pub struct SensitiveDetector;

struct CompiledPatterns {
    pem_private_key: Regex,
    jwt: Regex,
    aws_access_key: Regex,
    api_token: Regex,
    bearer_auth: Regex,
    connection_url_secret: Regex,
}

fn patterns() -> &'static CompiledPatterns {
    static PATTERNS: OnceLock<CompiledPatterns> = OnceLock::new();
    PATTERNS.get_or_init(|| CompiledPatterns {
        pem_private_key: Regex::new(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----")
            .expect("valid PEM regex"),
        jwt: Regex::new(r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b")
            .expect("valid JWT regex"),
        aws_access_key: Regex::new(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b").expect("valid AWS regex"),
        api_token: Regex::new(
            r"\b(?:ghp_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|glpat-[A-Za-z0-9_-]{20,}|xox[baprs]-[A-Za-z0-9-]{10,}|sk_(?:live|test)_[A-Za-z0-9]{16,}|sk-[A-Za-z0-9_-]{20,})\b",
        )
        .expect("valid token regex"),
        bearer_auth: Regex::new(r"(?i)\b(?:bearer|basic)\s+[A-Za-z0-9._~+/=-]{16,}")
            .expect("valid auth regex"),
        connection_url_secret: Regex::new(
            r"\b(?:postgres|postgresql|mysql|mongodb(?:\+srv)?|redis|amqp)://[^/\s:@]+:[^/\s@]+@",
        )
        .expect("valid DB URI regex"),
    })
}

impl SensitiveDetector {
    #[must_use]
    pub fn inspect_content(&self, content: &ClipboardContent) -> Option<SensitiveMatch> {
        let text = content.primary_text()?;
        self.inspect_text(&text)
    }

    #[must_use]
    pub fn inspect_text(&self, text: &str) -> Option<SensitiveMatch> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return None;
        }

        let p = patterns();
        if p.pem_private_key.is_match(trimmed) {
            return Some(SensitiveMatch {
                reason: "private_key",
            });
        }
        if p.jwt.is_match(trimmed) {
            return Some(SensitiveMatch { reason: "jwt" });
        }
        if p.aws_access_key.is_match(trimmed) {
            return Some(SensitiveMatch {
                reason: "aws_access_key",
            });
        }
        if p.api_token.is_match(trimmed) {
            return Some(SensitiveMatch {
                reason: "api_token",
            });
        }
        if p.bearer_auth.is_match(trimmed) {
            return Some(SensitiveMatch {
                reason: "auth_header",
            });
        }
        if p.connection_url_secret.is_match(trimmed) {
            return Some(SensitiveMatch {
                reason: "database_uri",
            });
        }

        if looks_like_strong_password(trimmed) {
            return Some(SensitiveMatch {
                reason: "password_like",
            });
        }

        None
    }
}

/// Detects single-line, whitespace-free high-complexity passwords (12–128 chars, >= 3 character classes)
/// while excluding common URLs and filesystem paths.
fn looks_like_strong_password(s: &str) -> bool {
    let len = s.chars().count();
    if !(12..=128).contains(&len) || s.chars().any(char::is_whitespace) {
        return false;
    }
    if s.starts_with("http://")
        || s.starts_with("https://")
        || s.starts_with("file://")
        || s.starts_with('/')
        || s.starts_with("~/")
        || s.contains("://")
    {
        return false;
    }

    let mut has_upper = false;
    let mut has_lower = false;
    let mut has_digit = false;
    let mut has_symbol = false;

    for ch in s.chars() {
        if ch.is_ascii_uppercase() {
            has_upper = true;
        } else if ch.is_ascii_lowercase() {
            has_lower = true;
        } else if ch.is_ascii_digit() {
            has_digit = true;
        } else if ch.is_ascii_punctuation() {
            has_symbol = true;
        }
    }

    let classes =
        u8::from(has_upper) + u8::from(has_lower) + u8::from(has_digit) + u8::from(has_symbol);
    classes >= 3 && has_symbol
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_known_secret_formats() {
        let detector = SensitiveDetector;

        assert_eq!(
            detector
                .inspect_text("ghp_1234567890abcdefghij1234567890")
                .map(|m| m.reason),
            Some("api_token")
        );
        assert_eq!(
            detector
                .inspect_text("postgres://admin:s3cr3tP@ss@db.example.com:5432/prod")
                .map(|m| m.reason),
            Some("database_uri")
        );
        assert_eq!(
            detector
                .inspect_text("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abc1234567890")
                .map(|m| m.reason),
            Some("jwt")
        );
        assert_eq!(
            detector
                .inspect_text("-----BEGIN OPENSSH PRIVATE KEY-----\nabc")
                .map(|m| m.reason),
            Some("private_key")
        );
        assert_eq!(
            detector.inspect_text("Tr0ub4dor&3!Xy").map(|m| m.reason),
            Some("password_like")
        );
    }

    #[test]
    fn ignores_normal_prose_urls_and_paths() {
        let detector = SensitiveDetector;
        assert!(detector
            .inspect_text("Hello world, this is a normal sentence.")
            .is_none());
        assert!(detector
            .inspect_text("https://github.com/abusyafii/CPMax/issues/123")
            .is_none());
        assert!(detector
            .inspect_text("/home/abusyafii/Projects/Secopy/Cargo.toml")
            .is_none());
    }
}

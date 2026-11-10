//! Hostile-text hygiene for tool output: redaction, capping and compaction (no IO).

use regex::Regex;
use std::sync::LazyLock;

/// (pattern, replacement). Order matters: structured credentials go first so the
/// generic `secret_param` rule only sees what is left.
static RULES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        (r"(?i)(Authorization:\s*Basic\s+)[A-Za-z0-9+/=]+", "${1}[redacted:basic_auth]"),
        (r"(?i)\b(Bearer\s+)[A-Za-z0-9._~+/=-]{8,}", "${1}[redacted:bearer]"),
        (r"([A-Za-z][A-Za-z0-9+.-]*://[^\s:/@]+:)[^\s@/]+(@)", "${1}[redacted:url_password]${2}"),
        (r"\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+", "[redacted:jwt]"),
        (r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b", "[redacted:aws_key]"),
        (r"\bgh[pousr]_[A-Za-z0-9]{36,}", "[redacted:github_token]"),
        (r"\bxox[abprs]-[A-Za-z0-9-]+", "[redacted:slack_token]"),
        (r"\bsk-[A-Za-z0-9_-]{20,}", "[redacted:api_key]"),
        (
            r#"(?i)((?:password|passwd|secret|token|api_key|apikey|access_token)=)[^\s&"',;]+"#,
            "${1}[redacted:secret_param]",
        ),
        (
            r#"(?i)("(?:password|passwd|secret|token|api_key|apikey|access_token)"\s*:\s*")[^"]*(")"#,
            "${1}[redacted:secret_param]${2}",
        ),
    ]
    .into_iter()
    .map(|(p, r)| (Regex::new(p).expect("static pattern"), r))
    .collect()
});

static BLANK_RUNS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\n\s*\n+").expect("static pattern"));
static SPACE_RUNS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\S\n]+").expect("static pattern"));

/// Replace credentials in `text` with `[redacted:<kind>]` markers. Keys of
/// key/value secrets and the user and host of URLs are kept for readability.
pub fn redact(text: &str) -> String {
    RULES.iter().fold(text.to_string(), |acc, (re, rep)| {
        re.replace_all(&acc, *rep).into_owned()
    })
}

/// Truncate to at most `max_chars` characters (not bytes); the flag says whether it cut.
pub fn cap(text: &str, max_chars: usize) -> (String, bool) {
    match text.char_indices().nth(max_chars) {
        Some((i, _)) => (text[..i].to_string(), true),
        None => (text.to_string(), false),
    }
}

/// Collapse whitespace runs and blank lines, then cap; a cut appends `\n[… <n> more chars]`.
pub fn compact(text: &str, max_chars: usize) -> String {
    let t = SPACE_RUNS.replace_all(text.trim(), " ");
    let t = BLANK_RUNS.replace_all(&t, "\n");
    let (mut out, cut) = cap(&t, max_chars);
    if cut {
        let more = t.chars().count() - max_chars;
        out.push_str(&format!("\n[… {more} more chars]"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_each_kind() {
        let jwt = [
            "eyJhbGciOiJIUzI1NiJ9",
            "eyJzdWIiOiIxMjM0NTY3ODkwIn0",
            "abc123_-XYZ",
        ]
        .join(".");
        let cases = [
            (
                "bearer",
                "Authorization: Bearer abcdef1234567890".to_string(),
            ),
            (
                "bearer",
                "sent Bearer abcdef1234567890 upstream".to_string(),
            ),
            (
                "basic_auth",
                "Authorization: Basic dXNlcjpwYXNzd29yZA==".to_string(),
            ),
            ("url_password", "postgres://app:pw0rd@db:5432/x".to_string()),
            ("jwt", format!("id {jwt} end")),
            ("aws_key", format!("key {}{}", "AKIA", "ABCDEFGHIJKLMNOP")),
            ("aws_key", format!("key {}{}", "ASIA", "ABCDEFGHIJKLMNOP")),
            (
                "github_token",
                format!("{}{}", "ghp_", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8"),
            ),
            (
                "slack_token",
                format!("{}{}", "xoxb-", "123456789012-abcdefABCDEF"),
            ),
            (
                "api_key",
                format!("{}{}", "sk-", "abcdefghijklmnopqrstuvwx"),
            ),
            ("secret_param", "token=abcdef123456".to_string()),
            (
                "secret_param",
                r#"{"password": "hunter2hunter2"}"#.to_string(),
            ),
        ];
        for (kind, input) in cases {
            let out = redact(&input);
            assert!(out.contains(&format!("[redacted:{kind}]")), "{kind}: {out}");
            for secret in [
                "abcdef1234567890",
                "dXNlcjpwYXNzd29yZA",
                "pw0rd",
                "eyJhbGci",
                "ABCDEFGHIJKLMNOP",
                "a1B2c3D4",
                "abcdefABCDEF",
                "abcdefghijklmnopqrstuvwx",
                "abcdef123456",
                "hunter2hunter2",
            ] {
                assert!(!out.contains(secret), "{kind} leaked {secret}: {out}");
            }
        }
    }

    #[test]
    fn keeps_the_key_of_secret_params() {
        assert_eq!(
            redact("password=hunter2hunter2"),
            "password=[redacted:secret_param]"
        );
    }

    #[test]
    fn url_password_keeps_user_and_host() {
        assert_eq!(
            redact("postgres://app:s3cret@db:5432/x"),
            "postgres://app:[redacted:url_password]@db:5432/x"
        );
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        let line = "2026-11-10T10:00:00Z trace_id=4bf92f3577b34da6a3ce929d0e0e4736 pod=task-runner-7d9f8b6c5-x2x4k level=info msg=\"token refreshed\" see http://svc:8080/health";
        assert_eq!(redact(line), line);
    }

    #[test]
    fn cap_counts_chars_not_bytes() {
        assert_eq!(cap("日本語テキスト", 3), ("日本語".to_string(), true));
        assert_eq!(cap("abc", 3), ("abc".to_string(), false));
    }

    #[test]
    fn compact_marks_what_it_cut() {
        assert_eq!(compact("a   b\n\n\n\nc", 100), "a b\nc");
        let out = compact(&"x".repeat(50), 10);
        assert_eq!(out, format!("{}\n[… 40 more chars]", "x".repeat(10)));
    }
}

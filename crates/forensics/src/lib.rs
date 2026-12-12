//! Hostile-text hygiene for tool output: redaction, capping and compaction (no IO).

mod cooccur;
mod digest;
mod jq;
mod reduce;
mod shift;
mod similar;

pub use cooccur::{Pair, Role, cooccur, render_cooccur};
pub use similar::{SIMILAR_CANDIDATE, SIMILAR_MIN, similar};

use regex::Regex;
use std::sync::LazyLock;

pub use digest::{PATTERN_COUNT, PATTERN_LAST, digest};
pub use jq::{JQ_PATH_MAX_CHARS, jq_path};
pub use reduce::{BRIEF_MAX_CHARS, Fetched, Limits, SILENT, SILENT_LABEL, brief, silent_series};

/// (pattern, replacement). Order matters: structured credentials go first so the
/// generic `secret_param` rules only see what is left.
static RULES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        (r"(?i)(Authorization:\s*Basic\s+)[A-Za-z0-9+/=]+", "${1}[redacted:basic_auth]"),
        (r"(?i)(Authorization:\s*Token\s+)\S+", "${1}[redacted:bearer]"),
        // The 8-char floor keeps prose such as "Bearer of bad news" intact.
        (r"(?i)\b(Bearer\s+)[A-Za-z0-9._~+/=-]{8,}", "${1}[redacted:bearer]"),
        // Greedy up to the last '@' before a '/': an unencoded '@' in the password must not leak its tail.
        (r"([A-Za-z][A-Za-z0-9+.-]*://[^\s:/@]+:)[^\s/]+(@)", "${1}[redacted:url_password]${2}"),
        (r"\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+", "[redacted:jwt]"),
        (r"\b(?:AKIA|ASIA)[A-Z0-9]{16}", "[redacted:aws_key]"),
        (r"\bgh[pousr]_[A-Za-z0-9]{36,}", "[redacted:github_token]"),
        (r"\bxox[abprs]-[A-Za-z0-9-]+", "[redacted:slack_token]"),
        (r"\bsk-[A-Za-z0-9_-]{20,}", "[redacted:api_key]"),
        // Kubernetes env pairs keep the name. The escaped forms (JSON inside a JSON string, as in
        // last-applied-configuration) come separately: `\"` ends the value, so `\\.` must not eat it.
        (
            r#"(?i)("name"\s*:\s*"[A-Za-z0-9_.-]*(?:password|secret|token|key)[A-Za-z0-9_.-]*"\s*,\s*"value"\s*:\s*")(?:[^"\\]|\\.)*(")"#,
            "${1}[redacted:secret_param]${2}",
        ),
        (
            r#"(?i)(\\"name\\"\s*:\s*\\"[A-Za-z0-9_.-]*(?:password|secret|token|key)[A-Za-z0-9_.-]*\\"\s*,\s*\\"value\\"\s*:\s*\\")[^"\\]*(\\")"#,
            "${1}[redacted:secret_param]${2}",
        ),
        (
            r#"(?i)([A-Za-z0-9_-]*(?:password|passwd|secret|token|api[_-]?key|apikey|access_token)\\"\s*[=:]\s*\\")[^"\\]*(\\")"#,
            "${1}[redacted:secret_param]${2}",
        ),
        // Quoted values (key=, key:, JSON), then bare ones. The key prefix covers db_password, client_secret.
        (
            r#"(?i)([A-Za-z0-9_-]*(?:password|passwd|secret|token|api[_-]?key|apikey|access_token)["']?\s*[=:]\s*")(?:[^"\\]|\\.)*(")"#,
            "${1}[redacted:secret_param]${2}",
        ),
        (
            r#"(?i)([A-Za-z0-9_-]*(?:password|passwd|secret|token|api[_-]?key|apikey|access_token)["']?\s*[=:]\s*')(?:[^'\\]|\\.)*(')"#,
            "${1}[redacted:secret_param]${2}",
        ),
        (
            r#"(?i)((?:password|passwd|secret|token|api[_-]?key|apikey|access_token)["']?\s*[=:]\s*)[^\s&"',;]+"#,
            "${1}[redacted:secret_param]",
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

/// Collapse whitespace runs and blank lines (indentation is dropped), then cap; a cut appends `\n[… <n> more chars]`.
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

/// The JSON value in `raw`: the whole text when it parses, otherwise the first `{` or `[` from
/// which a complete object or array parses, with only whitespace after it. `None` when there is
/// none. Tries at most `MAX_STARTS` start positions, so hostile text costs a bounded number of
/// parses.
pub fn embedded_json(raw: &str) -> Option<serde_json::Value> {
    const MAX_STARTS: usize = 8;
    let structured = |text: &str| {
        serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .filter(|v| v.is_object() || v.is_array())
    };
    structured(raw.trim()).or_else(|| {
        raw.char_indices()
            .filter(|(_, c)| matches!(c, '{' | '['))
            .take(MAX_STARTS)
            .find_map(|(i, _)| structured(raw[i..].trim_end()))
    })
}

/// The JSON value a cut text starts with, closed at its last complete value.
///
/// `raw` is scanned from the first `{` or `[`; the prefix up to the last container closed inside
/// an outer one gets its open brackets closed and is parsed. A complete JSON value is returned as
/// is; mismatched brackets give `None`. One linear pass, whatever the nesting.
pub fn truncated_json(raw: &str) -> Option<serde_json::Value> {
    let start = raw
        .char_indices()
        .find(|(_, c)| matches!(c, '{' | '['))
        .map(|(i, _)| i)?;
    let mut stack: Vec<char> = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    // The open brackets below the last close are still `stack[..depth]` at the end: popping
    // under that depth is itself a close that moves `last`.
    let mut last: Option<(usize, usize)> = None;
    let mut complete_end: Option<usize> = None;
    for (i, c) in raw[start..].char_indices() {
        let pos = start + i;
        if in_string {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' | '[' => stack.push(c),
            '}' | ']' => {
                let expected = if c == '}' { '{' } else { '[' };
                if stack.pop() != Some(expected) {
                    return None;
                }
                if stack.is_empty() {
                    complete_end = Some(pos + 1);
                    break;
                }
                last = Some((pos + 1, stack.len()));
            }
            _ => {}
        }
    }

    if let Some(end) = complete_end {
        return serde_json::from_str::<serde_json::Value>(&raw[start..end]).ok();
    }
    let (pos, depth) = last?;
    let mut closed = raw[start..pos].to_string();
    for open in stack[..depth].iter().rev() {
        closed.push(if *open == '{' { '}' } else { ']' });
    }
    serde_json::from_str::<serde_json::Value>(&closed).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
    fn hardened_forms() {
        let cases = [
            (
                r#"password="abc def" x"#,
                r#"password="[redacted:secret_param]" x"#,
            ),
            ("password='abc' x", "password='[redacted:secret_param]' x"),
            ("u://u:p@ss@h/x", "u://u:[redacted:url_password]@h/x"),
            (
                r#"{"db_password": "a\"b-leak"}"#,
                r#"{"db_password": "[redacted:secret_param]"}"#,
            ),
            (
                r#"{"client_secret":"v","x-api-key":"w"}"#,
                r#"{"client_secret":"[redacted:secret_param]","x-api-key":"[redacted:secret_param]"}"#,
            ),
            ("token: abc123", "token: [redacted:secret_param]"),
            ("api_key = abc123", "api_key = [redacted:secret_param]"),
            ("x-api-key: abc123", "x-api-key: [redacted:secret_param]"),
            (
                "Authorization: Token xyz",
                "Authorization: Token [redacted:bearer]",
            ),
            (
                "authorization: bearer abcdef1234567890",
                "authorization: bearer [redacted:bearer]",
            ),
            (
                "the token expired; Bearer of bad news",
                "the token expired; Bearer of bad news",
            ),
        ];
        for (input, want) in cases {
            assert_eq!(redact(input), want, "{input}");
        }
        assert!(!redact(&format!("{}{}X", "AKIA", "ABCDEFGHIJKLMNOP")).contains("ABCDEF"));
    }

    #[test]
    fn redacts_escaped_json() {
        assert_eq!(
            redact(r#"{\"db_password\": \"hunter2\", \"user\": \"app\"}"#),
            r#"{\"db_password\": \"[redacted:secret_param]\", \"user\": \"app\"}"#
        );
    }

    #[test]
    fn redacts_kubernetes_env_pairs_keeping_the_name() {
        let cases = [
            (
                r#"{"name":"DB_PASSWORD","value":"hunter2"}"#,
                r#"{"name":"DB_PASSWORD","value":"[redacted:secret_param]"}"#,
            ),
            (
                r#"{\"name\":\"api_token\", \"value\": \"hunter2\"}"#,
                r#"{\"name\":\"api_token\", \"value\": \"[redacted:secret_param]\"}"#,
            ),
        ];
        for (input, want) in cases {
            assert_eq!(redact(input), want, "{input}");
        }
    }

    #[test]
    fn leaves_non_secret_env_pairs_alone() {
        for line in [
            r#"{"name":"LOG_LEVEL","value":"debug"}"#,
            r#"{\"name\":\"LOG_LEVEL\",\"value\":\"debug\"}"#,
        ] {
            assert_eq!(redact(line), line);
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

    #[test]
    fn embedded_json_after_prose() {
        let raw = "Found 395 indices:\n[{\"index\":\"a\",\"docs.count\":60},{\"index\":\"b\"}]";
        assert_eq!(
            embedded_json(raw),
            Some(json!([{"index": "a", "docs.count": 60}, {"index": "b"}]))
        );
        assert_eq!(embedded_json("{\"a\":1}"), Some(json!({"a": 1})));
        assert_eq!(embedded_json("count {approx}: [1,2]"), Some(json!([1, 2])));
        assert_eq!(
            embedded_json("Résultat : {\"é\":true}"),
            Some(json!({"é": true}))
        );
    }

    #[test]
    fn embedded_json_refuses_scalars_and_trailing_text() {
        for raw in ["42", "\"text\"", "no json here", "[1,2] and more"] {
            assert_eq!(embedded_json(raw), None, "{raw}");
        }
    }

    #[test]
    fn truncated_json_closes_at_last_complete_value() {
        assert_eq!(
            truncated_json(r#"{"a":[{"b":1},{"b":2},{"b":""#),
            Some(json!({"a": [{"b": 1}, {"b": 2}]}))
        );
    }

    #[test]
    fn truncated_json_handles_brackets_and_escaped_quotes_in_strings() {
        let raw = r#"{"a":[{"s":"x]y}z\""},{"b":1},{"c":""#;
        assert_eq!(
            truncated_json(raw),
            Some(json!({"a": [{"s": "x]y}z\""}, {"b": 1}]}))
        );
    }

    #[test]
    fn truncated_json_returns_none_when_no_complete_value() {
        assert_eq!(truncated_json("no json here"), None);
        assert_eq!(truncated_json(r#"{"a":""#), None);
    }

    #[test]
    fn truncated_json_keeps_outer_brackets_after_a_deeper_open() {
        assert_eq!(truncated_json(r#"{"a":[[1],[2"#), Some(json!({"a": [[1]]})));
        assert_eq!(truncated_json(r#"{"a":[1}"#), None);
    }
}

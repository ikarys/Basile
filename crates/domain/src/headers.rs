//! Admin-supplied HTTP headers for an MCP source, validated against injection and smuggling.

use serde::{Deserialize, Serialize};

/// One header sent with every request the source makes; the value is a secret.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    pub name: String,
    pub value: String,
}

impl std::fmt::Debug for Header {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Header")
            .field("name", &self.name)
            .field("value", &"***")
            .finish()
    }
}

// The HTTP client or the MCP transport owns these; overriding them breaks framing or the session.
const RESERVED: [&str; 9] = [
    "Host",
    "Content-Length",
    "Content-Type",
    "Accept",
    "Connection",
    "Transfer-Encoding",
    "Cookie",
    "Mcp-Session-Id",
    "Mcp-Protocol-Version",
];

/// Validates every header, reporting the first failure as an error code.
pub fn check(headers: &[Header]) -> Result<(), &'static str> {
    let mut seen: Vec<&str> = Vec::new();
    for header in headers {
        if !valid_name(&header.name) {
            return Err("header_name_invalid");
        }
        if RESERVED
            .iter()
            .any(|reserved| reserved.eq_ignore_ascii_case(&header.name))
        {
            return Err("header_name_reserved");
        }
        if !valid_value(&header.value) {
            return Err("header_value_invalid");
        }
        if seen
            .iter()
            .any(|name| name.eq_ignore_ascii_case(&header.name))
        {
            return Err("duplicate_header");
        }
        seen.push(&header.name);
    }
    Ok(())
}

/// Applies an edit to the stored headers; an empty value in the edit keeps the stored one.
pub fn merge(stored: &[Header], edit: &[Header]) -> Result<Vec<Header>, &'static str> {
    let mut merged = Vec::with_capacity(edit.len());
    for header in edit {
        if header.value.is_empty() {
            let kept = stored
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(&header.name))
                .map(|s| s.value.clone())
                .ok_or("header_value_required")?;
            merged.push(Header {
                name: header.name.clone(),
                value: kept,
            });
        } else {
            merged.push(header.clone());
        }
    }
    Ok(merged)
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(is_tchar)
}

fn valid_value(value: &str) -> bool {
    // CR, LF and NUL would let a value inject another header or split the request.
    !value.is_empty()
        && value
            .chars()
            .all(|c| matches!(c, '\t' | ' ' | '\x21'..='\x7e'))
}

fn is_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(name: &str, value: &str) -> Header {
        Header {
            name: name.to_string(),
            value: value.to_string(),
        }
    }

    #[test]
    fn refuses_reserved_names() {
        for name in RESERVED {
            assert_eq!(check(&[h(name, "x")]), Err("header_name_reserved"));
            assert_eq!(
                check(&[h(&name.to_lowercase(), "x")]),
                Err("header_name_reserved")
            );
        }
    }

    #[test]
    fn refuses_crlf_in_value() {
        for value in ["a\r\nX-Evil: 1", "a\nb", "a\0b", "é", ""] {
            assert_eq!(check(&[h("X-Test", value)]), Err("header_value_invalid"));
        }
    }

    #[test]
    fn refuses_invalid_name() {
        for name in ["X Bad", "", "Ä", "X:Y"] {
            assert_eq!(check(&[h(name, "v")]), Err("header_name_invalid"));
        }
    }

    #[test]
    fn refuses_duplicate_case_insensitive() {
        let headers = [
            h("Authorization", "Bearer a"),
            h("authorization", "Bearer b"),
        ];
        assert_eq!(check(&headers), Err("duplicate_header"));
    }

    #[test]
    fn accepts_private_token() {
        assert_eq!(check(&[h("PRIVATE-TOKEN", "glpat-x")]), Ok(()));
        assert_eq!(check(&[h("Authorization", "Bearer a.b c")]), Ok(()));
        assert_eq!(check(&[h("X-Note", "two\twords")]), Ok(()));
    }

    #[test]
    fn merge_keeps_empty_value() {
        let stored = [h("Authorization", "Bearer s")];
        let edit = [h("authorization", "")];
        assert_eq!(
            merge(&stored, &edit),
            Ok(vec![h("authorization", "Bearer s")])
        );
    }

    #[test]
    fn merge_refuses_empty_unknown() {
        let stored = [h("A", "1")];
        let edit = [h("B", "")];
        assert_eq!(merge(&stored, &edit), Err("header_value_required"));
    }

    #[test]
    fn merge_drops_removed_and_sets_new() {
        let stored = [h("A", "1"), h("B", "2")];
        let edit = [h("B", "3")];
        assert_eq!(merge(&stored, &edit), Ok(vec![h("B", "3")]));
    }

    #[test]
    fn debug_hides_value() {
        let rendered = format!("{:?}", h("PRIVATE-TOKEN", "s3cret"));
        assert!(!rendered.contains("s3cret"));
        assert!(rendered.contains("PRIVATE-TOKEN"));
    }
}

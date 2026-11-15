//! Safe, bounded jq path subset for untrusted LLM-supplied expressions.

use serde_json::Value;

/// Longest accepted path.
pub const JQ_PATH_MAX_CHARS: usize = 128;

const MAX_SEGMENTS: usize = 32;

static NULL: Value = Value::Null;

#[derive(Debug, Clone)]
enum Segment {
    Key(String),
    Index(i64),
    Iterate,
}

/// Values selected by a jq path such as `.items[].metadata.name`: `.key`, `."any key"`,
/// `["key"]`, `[N]` (negative counts from the end), `[]` (array elements or object values).
/// Like jq, a missing key or an out-of-range index yields null; unlike jq, indexing the wrong
/// type yields nothing instead of an error, as with jq's `?`.
pub fn jq_path<'a>(input: &'a Value, path: &str) -> Result<Vec<&'a Value>, String> {
    let trimmed = path.trim_matches(|c: char| c.is_ascii_whitespace());

    if trimmed.is_empty() {
        return Err("empty path; use \".\" for identity".to_string());
    }

    let char_count = trimmed.chars().count();
    if char_count > JQ_PATH_MAX_CHARS {
        return Err(format!(
            "path too long: {char_count} characters; max {JQ_PATH_MAX_CHARS}"
        ));
    }

    if !trimmed.starts_with('.') {
        return Err("path not starting with '.'; start with .".to_string());
    }

    let segments = parse_path(trimmed)?;
    Ok(evaluate(input, &segments))
}

fn parse_path(path: &str) -> Result<Vec<Segment>, String> {
    let mut segments = Vec::new();
    let mut i = 0;

    while i < path.len() {
        if path.as_bytes()[i] == b'.' {
            i += 1;

            if i == path.len() {
                if segments.is_empty() {
                    return Ok(segments);
                }
                return Err(unexpected_char(path, i - 1));
            }

            let c = match char_at(path, i) {
                Some(c) => c,
                None => return Err(unexpected_char(path, i)),
            };

            match c {
                'a'..='z' | 'A'..='Z' | '_' => {
                    let start = i;
                    while i < path.len() && is_name_char(path.as_bytes()[i]) {
                        i += 1;
                    }
                    let name = &path[start..i];
                    push_segment(&mut segments, Segment::Key(name.to_string()))?;
                }
                '"' => {
                    let (key, next) = parse_quoted(path, i)?;
                    push_segment(&mut segments, Segment::Key(key))?;
                    i = next;
                }
                '[' => {
                    let (segment, next) = parse_bracket(path, i)?;
                    push_segment(&mut segments, segment)?;
                    i = next;
                }
                _ => return Err(unexpected_char_at(c, char_pos(path, i))),
            }
        } else if path.as_bytes()[i] == b'[' {
            let (segment, next) = parse_bracket(path, i)?;
            push_segment(&mut segments, segment)?;
            i = next;
        } else {
            let c = match char_at(path, i) {
                Some(c) => c,
                None => return Err(unexpected_char(path, i)),
            };
            return Err(unexpected_char_at(c, char_pos(path, i)));
        }
    }

    Ok(segments)
}

fn push_segment(segments: &mut Vec<Segment>, segment: Segment) -> Result<(), String> {
    if segments.len() >= MAX_SEGMENTS {
        return Err("too many segments; max 32".to_string());
    }
    segments.push(segment);
    Ok(())
}

fn parse_quoted(path: &str, i: usize) -> Result<(String, usize), String> {
    let mut j = i + 1;

    while j < path.len() {
        match path.as_bytes()[j] {
            b'\\' => {
                if j + 1 >= path.len() {
                    return Err("unterminated string; close the quoted key".to_string());
                }
                j += 2;
            }
            b'"' => break,
            _ => j += 1,
        }
    }

    if j == path.len() {
        return Err("unterminated string; close the quoted key".to_string());
    }

    let literal = &path[i..=j];
    let key = serde_json::from_str::<String>(literal)
        .map_err(|_| "bad quoted key; use a valid JSON string".to_string())?;

    Ok((key, j + 1))
}

fn parse_bracket(path: &str, i: usize) -> Result<(Segment, usize), String> {
    if i + 1 >= path.len() {
        return Err("bad index; use [N], [\"key\"], or []".to_string());
    }

    match path.as_bytes()[i + 1] {
        b']' => Ok((Segment::Iterate, i + 2)),
        b'"' => {
            let (key, after) = parse_quoted(path, i + 1)?;
            if after >= path.len() || path.as_bytes()[after] != b']' {
                return Err("bad index; use [N], [\"key\"], or []".to_string());
            }
            Ok((Segment::Key(key), after + 1))
        }
        _ => {
            let start = i + 1;
            let mut j = start;

            if j < path.len() && path.as_bytes()[j] == b'-' {
                j += 1;
            }

            let digits_start = j;
            while j < path.len() && path.as_bytes()[j].is_ascii_digit() {
                j += 1;
            }

            if j == digits_start || j >= path.len() || path.as_bytes()[j] != b']' {
                return Err("bad index; use [N], [\"key\"], or []".to_string());
            }

            let index = path[start..j]
                .parse::<i64>()
                .map_err(|_| "bad index; use [N], [\"key\"], or []".to_string())?;

            Ok((Segment::Index(index), j + 1))
        }
    }
}

fn evaluate<'a>(input: &'a Value, segments: &[Segment]) -> Vec<&'a Value> {
    let mut frontier = vec![input];

    for segment in segments {
        let mut next = Vec::new();

        for value in frontier {
            match segment {
                Segment::Key(key) => match value {
                    Value::Object(map) => match map.get(key) {
                        Some(found) => next.push(found),
                        None => next.push(&NULL),
                    },
                    Value::Null => next.push(&NULL),
                    _ => {}
                },
                Segment::Index(index) => match value {
                    Value::Array(arr) => {
                        let at = if *index < 0 {
                            usize::try_from(index.unsigned_abs())
                                .ok()
                                .and_then(|back| arr.len().checked_sub(back))
                        } else {
                            usize::try_from(*index).ok()
                        };
                        next.push(at.and_then(|at| arr.get(at)).unwrap_or(&NULL));
                    }
                    Value::Null => next.push(&NULL),
                    _ => {}
                },
                Segment::Iterate => match value {
                    Value::Array(arr) => next.extend(arr.iter()),
                    Value::Object(map) => next.extend(map.values()),
                    _ => {}
                },
            }
        }

        frontier = next;
    }

    frontier
}

fn char_at(s: &str, i: usize) -> Option<char> {
    s.get(i..).and_then(|rest| rest.chars().next())
}

fn char_pos(s: &str, i: usize) -> usize {
    s.get(..i).map_or(0, |prefix| prefix.chars().count())
}

fn is_name_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn unexpected_char(path: &str, i: usize) -> String {
    unexpected_char_at(char_at(path, i).unwrap_or('?'), char_pos(path, i))
}

fn unexpected_char_at(c: char, pos: usize) -> String {
    format!(
        "unexpected character {c:?} at {pos}; only .key, .\"key\", [N], [\"key\"] and [] are supported"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn identity() {
        let input = json!({"a": 1});
        assert_eq!(jq_path(&input, ".").unwrap(), vec![&input]);
    }

    #[test]
    fn nested_keys() {
        let input = json!({"a": {"b": {"c": 42}}});
        let expected = json!(42);
        assert_eq!(jq_path(&input, ".a.b.c").unwrap(), vec![&expected]);
    }

    #[test]
    fn quoted_key_with_space_and_escaped_quote() {
        let input = json!({"a b": {"c\"d": 1}});
        let expected = json!(1);
        let path = ".\"a b\".\"c\\\"d\"";
        assert_eq!(jq_path(&input, path).unwrap(), vec![&expected]);
    }

    #[test]
    fn bracket_key() {
        let input = json!({"key": 7});
        let expected = json!(7);
        assert_eq!(jq_path(&input, ".[\"key\"]").unwrap(), vec![&expected]);
    }

    #[test]
    fn positive_index() {
        let input = json!([10, 20, 30]);
        let expected = json!(20);
        assert_eq!(jq_path(&input, ".[1]").unwrap(), vec![&expected]);
    }

    #[test]
    fn negative_index() {
        let input = json!([10, 20, 30]);
        let expected = json!(30);
        assert_eq!(jq_path(&input, ".[-1]").unwrap(), vec![&expected]);
    }

    #[test]
    fn out_of_range_index_yields_null() {
        let input = json!([10, 20, 30]);
        let expected = json!(null);
        assert_eq!(jq_path(&input, ".[3]").unwrap(), vec![&expected]);
        assert_eq!(jq_path(&input, ".[-4]").unwrap(), vec![&expected]);
    }

    #[test]
    fn iterate_array() {
        let input = json!([10, 20, 30]);
        let a = json!(10);
        let b = json!(20);
        let c = json!(30);
        assert_eq!(jq_path(&input, ".[]").unwrap(), vec![&a, &b, &c]);
    }

    #[test]
    fn iterate_object() {
        let input = json!({"a": 1, "b": 2});
        let a = json!(1);
        let b = json!(2);
        assert_eq!(jq_path(&input, ".[]").unwrap(), vec![&a, &b]);
    }

    #[test]
    fn missing_key_yields_null() {
        let input = json!({"a": 1});
        let expected = json!(null);
        assert_eq!(jq_path(&input, ".b").unwrap(), vec![&expected]);
    }

    #[test]
    fn wrong_type_yields_empty() {
        let number = json!(1);
        assert!(jq_path(&number, ".a").unwrap().is_empty());
        assert!(jq_path(&number, ".[0]").unwrap().is_empty());
        assert!(jq_path(&number, ".[]").unwrap().is_empty());

        let string = json!("s");
        assert!(jq_path(&string, ".[0]").unwrap().is_empty());
    }

    #[test]
    fn null_key_and_index_yield_null() {
        let input = json!(null);
        let expected = json!(null);
        assert_eq!(jq_path(&input, ".a").unwrap(), vec![&expected]);
        assert_eq!(jq_path(&input, ".[0]").unwrap(), vec![&expected]);
        assert!(jq_path(&input, ".[]").unwrap().is_empty());
    }

    #[test]
    fn array_of_objects_iteration() {
        let input = json!({"a": [{"b": 1}, {"b": 2}]});
        let one = json!(1);
        let two = json!(2);
        assert_eq!(jq_path(&input, ".a[].b").unwrap(), vec![&one, &two]);
    }

    #[test]
    fn error_cases() {
        let input = json!(null);

        assert!(jq_path(&input, "").is_err());

        let too_long = format!(".{}", "a".repeat(128));
        assert!(jq_path(&input, &too_long).is_err());

        let too_many_segments = vec![".a"; 33].concat();
        assert!(jq_path(&input, &too_many_segments).is_err());

        assert!(jq_path(&input, "a").is_err());
        assert!(jq_path(&input, ".a | .b").is_err());
        assert!(jq_path(&input, ".\"abc").is_err());
        assert!(jq_path(&input, ".[abc]").is_err());
    }
}

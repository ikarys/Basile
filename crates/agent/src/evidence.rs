//! Reading a stored result by parts, when it was too large to show whole.

use basile_domain::settings::Settings;
use basile_forensics::{cap, redact};
use basile_store::{PgConnection, cases};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::offer::ToolSpec;

/// JSON whose compact form fits this many characters stays on one search line.
const SEARCH_FIT_CHARS: usize = 300;
/// One search line is cut at this many characters.
const SEARCH_LINE_CHARS: usize = 2_000;
/// Longest `evidence_search` query.
const SEARCH_QUERY_MAX_CHARS: usize = 128;

/// A tool's error message handed back to the model is cut at this many characters.
pub const ERROR_MAX_CHARS: usize = 4_000;

const SPEC_DESCRIPTION: &str = "Read the raw lines of one piece of evidence of this case. With a query, only the lines containing it (literal text, case-insensitive); without, every line. On JSON evidence, filter is a jq path (.key, .\"key\", [N], [] only, e.g. .items[].metadata.name) and the lines are its outputs, before the query applies. Pages count from 0.";
/// Name of the tool that reads a stored result by parts.
pub const TOOL: &str = "evidence_search";

/// Answer an `evidence_search` call. The evidence id comes from the model, so it is looked up
/// within `case_id` only (broken object-level authorization); a refusal is an answer, not an error.
pub async fn search(
    conn: &mut PgConnection,
    case_id: Uuid,
    args: &Value,
    settings: &Settings,
) -> anyhow::Result<String> {
    let refuse = |message: &str| Ok(json!({ "refused": message }).to_string());
    let query = match &args["query"] {
        Value::Null => None,
        Value::String(q)
            if (1..=SEARCH_QUERY_MAX_CHARS).contains(&q.chars().count())
                && !q.chars().any(char::is_control) =>
        {
            Some(q.as_str())
        }
        _ => return refuse("query must be 1 to 128 characters without control characters."),
    };
    let page = match &args["page"] {
        Value::Null => 0,
        page => match page.as_u64().and_then(|p| usize::try_from(p).ok()) {
            Some(page) => page,
            None => return refuse("page must be an integer, 0 or more."),
        },
    };
    let Some(id) = args["evidence_id"].as_i64() else {
        return refuse("evidence_id must be an integer.");
    };
    let found = cases::get_evidence(conn, id)
        .await?
        .filter(|e| e.case_id.0 == case_id);
    let Some(evidence) = found else {
        return refuse("No such evidence in this case.");
    };
    let filtered;
    let raw = match &args["filter"] {
        Value::Null => evidence.raw.0.as_str(),
        Value::String(filter) if !filter.chars().any(char::is_control) => {
            match jq_lines(&evidence.raw.0, filter) {
                Ok(lines) => {
                    filtered = lines;
                    filtered.as_str()
                }
                Err(message) => return refuse(&message),
            }
        }
        _ => return refuse("filter must be a jq path without control characters."),
    };
    Ok(search_page(
        raw,
        query,
        page,
        id,
        settings.search_page_lines,
        settings.search_max_chars,
    ))
}

/// An error as the model reads it: a server's own words ("query must start with a stream filter")
/// let it fix the call instead of retrying blind. Scrubbed and redacted like any tool output.
pub fn error_text(message: &str) -> String {
    let (text, _) = cap(&redact(&cases::scrub(message)), ERROR_MAX_CHARS);
    match text.trim() {
        "" => "the tool failed without a message".to_string(),
        text => text.to_string(),
    }
}

/// The tool that reads a stored result by parts.
pub fn spec() -> ToolSpec {
    ToolSpec {
        name: TOOL.to_string(),
        source: String::new(),
        tool: TOOL.to_string(),
        description: SPEC_DESCRIPTION.to_string(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "evidence_id": { "type": "integer" },
                "query": { "type": "string", "minLength": 1, "maxLength": SEARCH_QUERY_MAX_CHARS },
                "filter": { "type": "string", "minLength": 1, "maxLength": basile_forensics::JQ_PATH_MAX_CHARS },
                "page": { "type": "integer", "minimum": 0 },
            },
            "required": ["evidence_id"],
        }),
        read: true,
    }
}

/// The text blocks of an MCP result; anything else is kept as its JSON so nothing is lost.
pub fn extract_text(result: &Value) -> String {
    let texts: Vec<&str> = result["content"]
        .as_array()
        .map(|blocks| blocks.iter().filter_map(|b| b["text"].as_str()).collect())
        .unwrap_or_default();
    if texts.is_empty() {
        result.to_string()
    } else {
        texts.join("\n")
    }
}

/// JSON laid out for line search: a value whose compact form fits `SEARCH_FIT_CHARS` stays on
/// one line, so a match shows a whole small record; a larger one opens like pretty-printing.
fn search_layout(v: &Value) -> String {
    let mut out = String::new();
    layout_value(v, "", "", 0, &mut out);
    out
}

// Hostile nesting must not overflow the stack, so past this depth the compact form goes out
// whatever its size.
const SEARCH_MAX_DEPTH: usize = 64;

fn layout_value(v: &Value, indent: &str, prefix: &str, depth: usize, out: &mut String) {
    let compact = v.to_string();
    let fits = prefix.chars().count() + compact.chars().count() <= SEARCH_FIT_CHARS;
    match v {
        Value::Array(items) if !items.is_empty() && !fits && depth <= SEARCH_MAX_DEPTH => {
            let child = format!("{indent}  ");
            out.push_str(indent);
            out.push_str(prefix);
            out.push_str("[\n");
            for (i, item) in items.iter().enumerate() {
                layout_value(item, &child, "", depth + 1, out);
                if i + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(indent);
            out.push(']');
        }
        Value::Object(entries) if !entries.is_empty() && !fits && depth <= SEARCH_MAX_DEPTH => {
            let child = format!("{indent}  ");
            out.push_str(indent);
            out.push_str(prefix);
            out.push_str("{\n");
            for (i, (key, value)) in entries.iter().enumerate() {
                let key = format!("{}: ", Value::String(key.clone()));
                layout_value(value, &child, &key, depth + 1, out);
                if i + 1 < entries.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(indent);
            out.push('}');
        }
        // Compact whatever the size: a small record, or nesting past the depth guard.
        _ => {
            out.push_str(indent);
            out.push_str(prefix);
            out.push_str(&compact);
        }
    }
}

/// Records of a raw made of JSON lines (two or more non-empty lines, each a JSON value).
fn json_lines(raw: &str) -> Option<Vec<Value>> {
    let records = raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    (records.len() > 1).then_some(records)
}

/// The outputs of a jq path over a JSON raw, one compact value per line, as jq prints them:
/// JSON lines are separate inputs, like a jq stream.
fn jq_lines(raw: &str, filter: &str) -> Result<String, String> {
    let inputs = json_lines(raw)
        .or_else(|| {
            serde_json::from_str::<Value>(raw)
                .ok()
                .or_else(|| basile_forensics::embedded_json(raw))
                .or_else(|| basile_forensics::truncated_json(raw))
                .map(|value| vec![value])
        })
        .ok_or("This evidence is not JSON; use query instead of filter.")?;
    let mut out = String::new();
    for input in &inputs {
        for value in basile_forensics::jq_path(input, filter)? {
            out.push_str(&value.to_string());
            out.push('\n');
        }
    }
    Ok(out)
}

/// One page of the lines of `raw` that contain `query` (all lines when absent), numbered from 1.
/// JSON, even after a line of prose or cut at capture, is laid out for line search first so a
/// one-line answer still has lines. The query is a literal, never compiled; the result stays within `max` characters,
/// header included.
fn search_page(
    raw: &str,
    query: Option<&str>,
    page: usize,
    id: i64,
    lines: usize,
    max: usize,
) -> String {
    // JSON lines (VictoriaLogs, Loki raw) are one record per line already; pretty-printing
    // would keep only the first object.
    let json_lines = json_lines(raw).is_some();
    let pretty = (!json_lines)
        .then(|| {
            basile_forensics::embedded_json(raw)
                .or_else(|| basile_forensics::truncated_json(raw))
                .map(|v| search_layout(&v))
        })
        .flatten();
    let text = pretty.as_deref().unwrap_or(raw);
    let needle = query.map(str::to_lowercase);
    let total = text.lines().count();
    let hits: Vec<(usize, &str)> = text
        .lines()
        .enumerate()
        .filter(|(_, line)| {
            needle
                .as_ref()
                .is_none_or(|needle| line.to_lowercase().contains(needle))
        })
        .collect();
    // The allowance is sized for the widest page numbers, so page boundaries do not depend on
    // which page is asked for.
    let allowance = format!(
        "[search] evidence {id}: {} matching lines of {total}; page {} of {}.",
        hits.len(),
        usize::MAX,
        usize::MAX
    )
    .chars()
    .count();
    // Greedy pages: each ends at `lines` lines or when the next would exceed `max`, and holds at
    // least one line, so every matching line appears on exactly one page.
    let mut pages: Vec<Vec<String>> = Vec::new();
    let mut used = usize::MAX;
    for (at, line) in &hits {
        let line: String = line.chars().take(SEARCH_LINE_CHARS.min(max / 2)).collect();
        let line = format!("\n{}: {line}", at + 1);
        let cost = line.chars().count();
        let fits = pages
            .last()
            .is_some_and(|p| p.len() < lines && used + cost <= max);
        if !fits {
            pages.push(Vec::new());
            used = allowance;
        }
        used += cost;
        pages.last_mut().expect("page just pushed").push(line);
    }
    let mut out = format!(
        "[search] evidence {id}: {} matching lines of {total}; page {page} of {}.",
        hits.len(),
        pages.len().max(1)
    );
    for line in pages.get(page).into_iter().flatten() {
        out.push_str(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(n: usize) -> String {
        (1..=n)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn search_pages_and_numbers_lines() {
        let raw = numbered(5);
        let first = search_page(&raw, None, 0, 7, 2, 3000);
        assert_eq!(
            first,
            "[search] evidence 7: 5 matching lines of 5; page 0 of 3.\n1: line 1\n2: line 2"
        );
        let last = search_page(&raw, None, 2, 7, 2, 3000);
        assert!(last.ends_with("\n5: line 5"), "{last}");
        let some = search_page(&raw, Some("LINE 4"), 0, 7, 2, 3000);
        assert!(some.starts_with("[search] evidence 7: 1 matching lines of 5; page 0 of 1."));
        assert!(some.ends_with("\n4: line 4"), "{some}");
    }

    #[test]
    fn jq_lines_reads_documents_and_json_line_streams() {
        let doc = r#"{"items":[{"name":"a"},{"name":"b"}]}"#;
        assert_eq!(
            jq_lines(doc, ".items[].name").as_deref(),
            Ok("\"a\"\n\"b\"\n")
        );
        let stream = "{\"level\":\"info\"}\n\n{\"level\":\"error\"}";
        assert_eq!(
            jq_lines(stream, ".level").as_deref(),
            Ok("\"info\"\n\"error\"\n")
        );
        let embedded = "HTTP 200\n{\"up\":true}";
        assert_eq!(jq_lines(embedded, ".up").as_deref(), Ok("true\n"));
        assert!(
            jq_lines("plain text", ".a")
                .unwrap_err()
                .contains("not JSON")
        );
        assert!(
            jq_lines(doc, ".items | length")
                .unwrap_err()
                .contains("unexpected character")
        );
    }

    #[test]
    fn search_reads_every_json_line() {
        let raw = r#"{"_msg":"first","_time":"t1"}
{"_msg":"ERROR: mirror failed","_time":"t2"}
{"_msg":"third","_time":"t3"}"#;
        let out = search_page(raw, Some("mirror failed"), 0, 1, 30, 3000);
        assert!(out.contains("1 matching lines of 3"), "{out}");
        assert!(
            out.ends_with(r#"2: {"_msg":"ERROR: mirror failed","_time":"t2"}"#),
            "{out}"
        );
    }

    #[test]
    fn search_is_literal_not_regex() {
        let raw = "a1b\naXXb\na.*b";
        let out = search_page(raw, Some("a.*b"), 0, 1, 30, 3000);
        assert!(out.contains("1 matching lines of 3"), "{out}");
        assert!(out.ends_with("\n3: a.*b"), "{out}");
    }

    #[test]
    fn search_keeps_small_json_on_one_line() {
        let out = search_page(r#"{"a":{"b":"needle"}}"#, Some("needle"), 0, 1, 30, 3000);
        assert!(out.contains("1 matching lines of 1"), "{out}");
        assert!(out.ends_with("\n1: {\"a\":{\"b\":\"needle\"}}"), "{out}");
    }

    #[test]
    fn search_pretty_prints_json_after_prose() {
        let raw = "Found 2 indices:\n[{\"index\":\"app-a\"},{\"index\":\"app-b\"}]";
        let out = search_page(raw, Some("app-b"), 0, 1, 30, 3000);
        assert!(out.contains("1 matching lines of 1"), "{out}");
        assert!(
            out.ends_with("[{\"index\":\"app-a\"},{\"index\":\"app-b\"}]"),
            "{out}"
        );
    }

    #[test]
    fn search_pretty_prints_json_cut_at_capture() {
        let raw = r#"[{"index":"app-a"},{"index":"app-b"},{"ind"#;
        let out = search_page(raw, Some("app-b"), 0, 1, 30, 3000);
        assert!(out.contains("app-b"), "{out}");
        assert!(out.contains("1 matching lines"), "{out}");
    }

    #[test]
    fn search_shows_metric_name_with_its_value() {
        let result: Vec<Value> = (0..40)
            .map(|i| {
                let name = format!("m_{i}");
                let value = i.to_string();
                json!({"metric": {"__name__": name, "job": "j"}, "value": [1700000000, value]})
            })
            .collect();
        let raw = json!({
            "status": "success",
            "data": {"resultType": "vector", "result": result}
        })
        .to_string();
        let out = search_page(&raw, Some("m_17\""), 0, 1, 30, 3000);
        assert!(out.contains("1 matching lines of"), "{out}");
        assert!(out.contains("m_17"), "{out}");
        assert!(out.contains("\"17\"]"), "{out}");
    }

    #[test]
    fn search_layout_stops_opening_past_the_depth_guard() {
        let mut v = json!("x".repeat(SEARCH_FIT_CHARS + 1));
        for _ in 0..100 {
            v = json!([v]);
        }
        let deepest = search_layout(&v)
            .lines()
            .map(|l| l.len() - l.trim_start().len())
            .max()
            .unwrap();
        assert_eq!(deepest, 2 * (SEARCH_MAX_DEPTH + 1));
    }

    #[test]
    fn search_pages_lose_no_line() {
        let raw = (1..=60)
            .map(|i| format!("{i:03}{}", "x".repeat(197)))
            .collect::<Vec<_>>()
            .join("\n");
        let first = search_page(&raw, None, 0, 1, 30, 3000);
        let q: usize = first
            .lines()
            .next()
            .and_then(|h| h.rsplit(" of ").next())
            .and_then(|n| n.trim_end_matches('.').parse().ok())
            .expect("page count");
        let mut seen = Vec::new();
        for p in 0..q {
            let out = search_page(&raw, None, p, 1, 30, 3000);
            assert!(out.chars().count() <= 3000, "page {p}");
            seen.extend(
                out.lines()
                    .skip(1)
                    .map(|l| l.split(':').next().unwrap().parse::<usize>().unwrap()),
            );
        }
        assert_eq!(seen, (1..=60).collect::<Vec<_>>());
    }

    #[test]
    fn search_page_past_the_end_is_empty() {
        let out = search_page(&numbered(40), None, 9, 1, 30, 3000);
        assert_eq!(
            out,
            "[search] evidence 1: 40 matching lines of 40; page 9 of 2."
        );
    }

    #[test]
    fn search_respects_max_chars() {
        let raw = (0..50)
            .map(|_| "x".repeat(100))
            .collect::<Vec<_>>()
            .join("\n");
        let out = search_page(&raw, None, 0, 1, 30, 1000);
        assert!(out.chars().count() <= 1000, "{}", out.chars().count());
        assert!(out.lines().count() > 3);
        let cut = search_page(&"y".repeat(5000), None, 0, 1, 30, 1000);
        assert!(cut.chars().count() <= 1000);
    }
}

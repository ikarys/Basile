//! Prompt text and the rebuild of the model conversation from stored steps.
//!
//! Nothing volatile (time, ids, counters) may appear before the first step, and every list is
//! sorted: the request prefix must be byte-identical from turn to turn so the server's prompt
//! cache keeps hitting.

use std::collections::{HashMap, HashSet, VecDeque};

use serde_json::{Value, json};
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};

use crate::toolset::ToolSpec;

/// Stored as a `notice` step when a run hits its budget; see [`earlier_turn`].
pub const BUDGET_NOTICE: &str = "The budget for this investigation is spent. Do not call source tools; your lead and memory writes may come with this reply. Give your best answer from the evidence collected so far, and list under `Limits` what you could not check.";

/// Stored as a `notice` step once, when at most [`LAST_CALLS`] source calls are left.
pub const LAST_CALLS_NOTICE: &str = "At most two source calls are left in this turn. Spend them on what would change your answer, then answer; file your lead and memory writes in that same reply.";
/// Source calls left when [`LAST_CALLS_NOTICE`] is sent.
pub const LAST_CALLS: u32 = 2;

/// Appended after the catalog in a chat turn, so the cached prefix stays the tool loop's.
pub const CHAT: &str = "\
Chat turn: the operator is talking with you; no plan was made and no source was swept.
- Answer in a few lines, without the report headings, unless the operator asks for a report.
- When a fact you need is missing (the application, the resource, the time, the error message), \
ask the operator for it in one short question instead of guessing; a reply without a tool call \
ends your turn.
- File your lead and the selectors worth remembering in the same reply as your answer: a cited \
answer sent with only those writes ends your turn.
- Otherwise call the sources as often as the question needs, then answer.";

/// The two meta tools that reach the source tools not sent natively; see [`split`].
pub const MCP_TOOLS: &str = "mcp_tools";
pub const MCP_CALL: &str = "mcp_call";

/// A source with more listed tools than this gets one catalog line instead of one per tool.
const FOLD_ABOVE: usize = 300;

/// OpenAI-compatible APIs refuse a request above 128 tools; two are kept for the meta tools.
const NATIVE_MAX_TOOLS: usize = 126;
/// Tool definitions are sent on every turn; past this size they would crowd out the evidence.
const NATIVE_MAX_CHARS: usize = 150_000;

/// Split the run's tools in two: those sent natively to the model, and those that do not fit and
/// are listed in the [`catalog`], reached through the two meta tools. Small sources go first, so
/// one huge source never pushes the others out.
pub fn split(specs: &[ToolSpec]) -> (Vec<ToolSpec>, Vec<ToolSpec>) {
    let size = |source: &str| specs.iter().filter(|s| s.source == source).count();
    let mut sources: Vec<&ToolSpec> = specs.iter().filter(|s| !s.source.is_empty()).collect();
    sources.sort_by_cached_key(|s| (size(&s.source), s.source.clone(), s.tool.clone()));

    let mut tools: Vec<ToolSpec> = specs
        .iter()
        .filter(|s| s.source.is_empty())
        .cloned()
        .collect();
    let mut listed = Vec::new();
    let mut chars = 0;
    for spec in sources {
        let cost = spec.description.len() + spec.input_schema.to_string().len();
        if tools.len() < NATIVE_MAX_TOOLS && chars + cost <= NATIVE_MAX_CHARS {
            chars += cost;
            tools.push(spec.clone());
        } else {
            listed.push(spec.clone());
        }
    }

    if !listed.is_empty() {
        tools.push(ToolSpec {
            name: MCP_TOOLS.to_string(),
            source: String::new(),
            tool: MCP_TOOLS.to_string(),
            description: "List a source's tools from the catalog in the system prompt (give only `server`), or get the full input schemas of named tools (give `tools`). Use it when the catalog shows a tool count or its parameters are not enough."
                .to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "server": {"type": "string"},
                    "tools": {"type": "array", "items": {"type": "string"}, "maxItems": 10}
                },
                "required": ["server"]
            }),
            read: false,
        });
        tools.push(ToolSpec {
            name: MCP_CALL.to_string(),
            source: String::new(),
            tool: MCP_CALL.to_string(),
            description: "Call a source tool from the catalog in the system prompt. `arguments` follows that tool's input schema."
                .to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "server": {"type": "string"},
                    "tool": {"type": "string"},
                    "arguments": {"type": "object"}
                },
                "required": ["server", "tool"]
            }),
            read: false,
        });
    }

    (tools, listed)
}

/// One line per source tool, sorted, for the system prompt; a source above [`FOLD_ABOVE`] tools
/// gets one line with its tool count instead. Empty without a source tool.
pub fn catalog(specs: &[ToolSpec]) -> String {
    let mut source_specs: Vec<&ToolSpec> = specs.iter().filter(|s| !s.source.is_empty()).collect();
    if source_specs.is_empty() {
        return String::new();
    }

    source_specs.sort_by(|a, b| a.source.cmp(&b.source).then_with(|| a.tool.cmp(&b.tool)));

    let mut lines = vec![
        "More source tools, beyond those you can call directly. Call them with mcp_call; get a full input schema with mcp_tools. `?` marks an optional parameter. A source shown with a tool count lists its tools through mcp_tools with only `server`."
            .to_string(),
    ];

    for group in source_specs.chunk_by(|a, b| a.source == b.source) {
        let source = &group[0].source;
        if group.len() > FOLD_ABOVE {
            lines.push(format!(
                "- {source}: {} tools (call mcp_tools with server only to list them)",
                group.len()
            ));
        } else {
            lines.push(format!("- {source}:"));
            lines.extend(group.iter().map(|spec| tool_line(spec)));
        }
    }

    lines.join("\n")
}

/// The answer to an `mcp_tools` call: the full input schemas of the named tools as a JSON array,
/// or the catalog lines of the source when no tool is named.
pub fn mcp_tools_answer(specs: &[ToolSpec], args: &Value) -> String {
    let server = args["server"].as_str().unwrap_or_default();
    if let Some(names) = args["tools"].as_array() {
        let found: Vec<Value> = names
            .iter()
            .filter_map(Value::as_str)
            .take(10)
            .map(|name| {
                specs
                    .iter()
                    .find(|s| !s.source.is_empty() && s.source == server && s.tool == name)
                    .map_or_else(
                        || json!({ "name": name, "error": "unknown tool" }),
                        |s| json!({ "name": s.tool, "description": s.description, "input_schema": s.input_schema }),
                    )
            })
            .collect();
        Value::Array(found).to_string()
    } else {
        let mut source_specs: Vec<&ToolSpec> = specs
            .iter()
            .filter(|s| !s.source.is_empty() && s.source == server)
            .collect();
        if source_specs.is_empty() {
            return "unknown server".to_string();
        }
        source_specs.sort_by(|a, b| a.tool.cmp(&b.tool));
        source_specs
            .iter()
            .map(|spec| tool_line(spec))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn tool_line(spec: &ToolSpec) -> String {
    let params = catalog_params(&spec.input_schema);
    let desc = first_sentence(&spec.description);
    if desc.is_empty() {
        format!("  - {}({})", spec.tool, params)
    } else {
        format!("  - {}({}): {}", spec.tool, params, desc)
    }
}

fn catalog_params(schema: &Value) -> String {
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return String::new();
    };

    let required = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .collect::<std::collections::HashSet<_>>()
        });

    let mut keys: Vec<&str> = props.keys().map(String::as_str).collect();
    keys.sort();

    keys.iter()
        .map(|key| {
            if required.as_ref().is_some_and(|r| r.contains(key)) {
                key.to_string()
            } else {
                format!("{key}?")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn first_sentence(desc: &str) -> String {
    let end = [desc.find(". "), desc.find('\n')]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(desc.len());
    desc[..end].trim().chars().take(120).collect()
}

/// The schema in the only top-level form every OpenAI-compatible API accepts: an object with
/// `properties` and no combinator. One refused schema would fail the whole request.
fn parameters(schema: &Value) -> Value {
    let mut map = schema.as_object().cloned().unwrap_or_default();
    for key in ["anyOf", "oneOf", "allOf", "not", "enum"] {
        map.remove(key);
    }
    map.insert("type".to_string(), json!("object"));
    if !map.get("properties").is_some_and(Value::is_object) {
        map.insert("properties".to_string(), json!({}));
    }
    Value::Object(map)
}

/// The OpenAI `tools` array. Sorted by name; `parameters` is the server's schema, see
/// [`parameters`].
pub fn tools_json(specs: &[ToolSpec]) -> Value {
    let mut sorted: Vec<&ToolSpec> = specs.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    Value::Array(
        sorted
            .into_iter()
            .map(|spec| {
                json!({
                    "type": "function",
                    "function": {
                        "name": spec.name,
                        "description": spec.description,
                        "parameters": parameters(&spec.input_schema),
                    },
                })
            })
            .collect(),
    )
}

fn text(payload: &Value, key: &str) -> String {
    payload[key].as_str().unwrap_or_default().to_string()
}

fn tool_message(payload: &Value, content: String) -> Value {
    json!({ "role": "tool", "tool_call_id": text(payload, "call_id"), "content": content })
}

/// The user message of a turn: the question plus the sources enabled for it. The per-turn fact
/// lives here, not in the system prompt, so changing it never invalidates the cached prefix.
/// Runs stored before `connectors` existed read as having none. `asked_at` is frozen at insert so
/// the model can resolve "last night" without a volatile clock breaking the cache; `utc_offset`
/// (minutes east of UTC, from the asker's browser) places a time given without a zone.
/// Model-facing notice for an empty environment map.
pub const EMPTY_MAP_NOTICE: &str = "The environment map has no entry for the sources of this turn: no discovery has been run on them, so stream, job and index names are unknown. List the names once per source (one listing call each) before querying, use the names exactly as returned, never guess a name twice, and record every selector that works with the memory tools you have.";

/// The asked-at time in the asker's zone, None without a valid offset.
pub fn asked_local(payload: &Value) -> Option<String> {
    let at = payload["asked_at"].as_str()?;
    // ponytail: the asker's offset at ask time; a question about a date across a DST change
    // is an hour off, a zone name and a tz database fix it if that matters.
    payload["utc_offset"]
        .as_i64()
        .filter(|m| (-840..=840).contains(m))
        .and_then(|m| UtcOffset::from_whole_seconds(m as i32 * 60).ok())
        .and_then(|offset| {
            let dt = OffsetDateTime::parse(at, &Rfc3339).ok()?;
            dt.to_offset(offset)
                .replace_nanosecond(0)
                .ok()?
                .format(&Rfc3339)
                .ok()
        })
}

pub fn question_text(payload: &Value) -> String {
    let ids: Vec<&str> = payload["connectors"]
        .as_array()
        .map(|list| list.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let sources = if ids.is_empty() {
        "No source is enabled for this turn: if the question needs data from a system, say so and that sources can be enabled in the Connectors panel.".to_string()
    } else {
        format!("Sources enabled for this turn: {}.", ids.join(", "))
    };
    let mut out = format!("{}\n\n{sources}", text(payload, "text"));
    if let Some(at) = payload["asked_at"].as_str() {
        let local = asked_local(payload);
        match local {
            Some(local) => out.push_str(&format!(
                " Asked at {at} (UTC), {local} in the asker's time zone: a time the question gives without a zone is in that zone, and the answer gives times in it."
            )),
            None => out.push_str(&format!(" Asked at {at} (UTC).")),
        }
        out.push_str(" This is the current time: no source holds data after it, so a period reaching past it ends there; never state a value or an event dated after it.");
    }
    for key in ["map", "leads"] {
        if let Some(section) = payload[key].as_str().filter(|s| !s.is_empty()) {
            out.push_str("\n\n");
            out.push_str(section);
        }
    }
    if payload["map_empty"] == true {
        out.push_str("\n\n");
        out.push_str(EMPTY_MAP_NOTICE);
    }
    out
}

/// Give every tool call of an earlier turn that never got a result a fixed answer, right after
/// its assistant message: the chat API rejects a dangling call, and a fixed text replays
/// identically.
pub fn close_orphans(messages: Vec<Value>) -> Vec<Value> {
    let mut out = Vec::with_capacity(messages.len());
    let mut open: Vec<String> = Vec::new();
    for message in messages {
        let is_tool = message["role"] == "tool";
        if !is_tool {
            flush_open(&mut open, &mut out);
        }
        if is_tool {
            let id = message["tool_call_id"].as_str().unwrap_or_default();
            open.retain(|o| o != id);
        } else if let Some(calls) = message["tool_calls"].as_array() {
            open = calls
                .iter()
                .filter_map(|c| c["id"].as_str().map(String::from))
                .collect();
        }
        out.push(message);
    }
    flush_open(&mut open, &mut out);
    out
}

fn flush_open(open: &mut Vec<String>, out: &mut Vec<Value>) {
    out.extend(open.drain(..).map(|id| {
        json!({ "role": "tool", "tool_call_id": id, "content": "Not run: the turn ended before this call." })
    }));
}

/// The evidence whose result is shown as its short digest so the conversation stays under `limit`
/// characters. `size` gives the characters of an evidence in full and as a digest.
///
/// When a result passes the limit, the oldest ones fold until half of it is free; results the
/// model has not read yet fold only as far as the limit itself requires. The outcome depends on
/// the steps alone, so a resumed run rebuilds the same messages, and it changes only when the
/// limit is passed again, so the prompt cache holds in between.
// ponytail: only tool results fold; a run whose digests and own text alone pass the limit ends in
// a model error. Summarising the oldest turns with the model is the next step if it happens.
pub fn folded<'a>(
    steps: impl Iterator<Item = &'a (String, Value)>,
    size: impl Fn(i64) -> (usize, usize),
    limit: usize,
) -> HashSet<i64> {
    let mut open: VecDeque<i64> = VecDeque::new();
    let mut read = 0;
    let mut total = 0;
    let mut folded = HashSet::new();
    for (kind, payload) in steps {
        match kind.as_str() {
            "tool_result" => {
                let id = payload["evidence_id"].as_i64().unwrap_or_default();
                total += size(id).0;
                open.push_back(id);
            }
            _ => total += payload.to_string().len(),
        }
        if matches!(kind.as_str(), "assistant" | "conclusion") {
            read = open.len();
        }
        if total <= limit {
            continue;
        }
        while let Some(id) = open.front().copied() {
            if total <= if read > 0 { limit / 2 } else { limit } {
                break;
            }
            open.pop_front();
            read = read.saturating_sub(1);
            let (full, digest) = size(id);
            total -= full.saturating_sub(digest);
            folded.insert(id);
        }
    }
    folded
}

/// Rebuild the conversation from `(kind, payload)` steps in order. `compact` maps an evidence id
/// to the text the model reads for it; steps that only exist for the audit trail are skipped.
pub fn messages(steps: &[(String, Value)], compact: &HashMap<i64, String>) -> Vec<Value> {
    steps
        .iter()
        .filter_map(|(kind, payload)| match kind.as_str() {
            "question" => Some(json!({ "role": "user", "content": question_text(payload) })),
            "notice" => Some(json!({ "role": "user", "content": text(payload, "text") })),
            // A final answer is stored as a conclusion step, not an assistant step; replayed in
            // a later turn it is what the model said.
            "conclusion" => Some(json!({ "role": "assistant", "content": text(payload, "text") })),
            "assistant" => {
                let mut message = json!({ "role": "assistant", "content": text(payload, "content") });
                let calls: Vec<Value> = payload["tool_calls"]
                    .as_array()
                    .map(|calls| {
                        calls
                            .iter()
                            .map(|call| {
                                json!({
                                    "id": call["id"],
                                    "type": "function",
                                    "function": { "name": call["name"], "arguments": call["arguments"] },
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if !calls.is_empty() {
                    message["tool_calls"] = Value::Array(calls);
                }
                Some(message)
            }
            "tool_result" => {
                let id = payload["evidence_id"].as_i64().unwrap_or_default();
                let body = compact.get(&id).cloned().unwrap_or_default();
                let body = match payload["cached_at"].as_str() {
                    Some(at) => format!("Served from the source cache, fetched at {at}.\n{body}"),
                    None => body,
                };
                let body = match payload["cooccur"].as_str() {
                    Some(block) => format!("{body}\n\n{block}"),
                    None => body,
                };
                Some(tool_message(payload, body))
            }
            "memory" => Some(tool_message(payload, text(payload, "text"))),
            "tool_error" => Some(tool_message(payload, format!("Error: {}", text(payload, "message")))),
            "rejected" => Some(tool_message(payload, format!("Error: {}", text(payload, "reason")))),
            "repeat" => {
                let id = payload["evidence_id"].as_i64().unwrap_or_default();
                Some(tool_message(
                    payload,
                    format!("Already collected as E-{id}; reuse that evidence, or read its raw lines with evidence_search."),
                ))
            }
            // The first round's brief is what the model reads after the question; a
            // `limier_fetch` brief answers that call.
            "brief" if payload["call_id"].is_string() => Some(tool_message(payload, text(payload, "text"))),
            "brief" => Some(json!({ "role": "user", "content": text(payload, "text") })),
            _ => None,
        })
        .collect()
}

/// The messages of a finished turn, replayed ahead of a later one. The budget notices only made
/// sense inside their own turn; replayed, they would tell the model not to use tools in the next
/// one. Dropping them is deterministic, so the prefix is stable from then on.
pub fn earlier_turn(steps: &[(String, Value)], compact: &HashMap<i64, String>) -> Vec<Value> {
    let kept: Vec<(String, Value)> = steps
        .iter()
        .filter(|(kind, payload)| {
            !(kind == "notice"
                && (payload["text"] == BUDGET_NOTICE || payload["text"] == LAST_CALLS_NOTICE))
        })
        .cloned()
        .collect();
    close_orphans(messages(&kept, compact))
}

/// An earlier turn as the planner sees it: the question and the conclusion as plain text.
pub fn earlier_exchange(steps: &[(String, Value)]) -> Vec<Value> {
    // The plan call offers no tools; replayed tool calls and results made the model imitate them
    // as text instead of writing the plan.
    steps
        .iter()
        .filter_map(|(kind, payload)| match kind.as_str() {
            "question" => Some(json!({ "role": "user", "content": question_text(payload) })),
            "conclusion" => Some(json!({ "role": "assistant", "content": text(payload, "text") })),
            _ => None,
        })
        .collect()
}

/// The line the engine appends to a report so the reader sees the moment its data stops.
pub fn data_cutoff(payload: &Value) -> Option<String> {
    let at = payload["asked_at"].as_str()?;
    match asked_local(payload) {
        Some(local) => Some(format!(
            "Data read up to {local} (time of the question); nothing later is known."
        )),
        None => Some(format!("Data read up to {at} UTC; nothing later is known.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn earlier_exchange_keeps_only_the_question_and_the_conclusion() {
        let steps = vec![
            step("question", json!({ "text": "why?" })),
            step(
                "assistant",
                json!({ "content": "", "tool_calls": [{ "id": "c1", "name": "q", "arguments": "{}" }] }),
            ),
            step("tool_result", json!({ "call_id": "c1", "evidence_id": 1 })),
            step("conclusion", json!({ "text": "because" })),
        ];
        assert_eq!(
            earlier_exchange(&steps),
            vec![
                json!({ "role": "user", "content": question_text(&steps[0].1) }),
                json!({ "role": "assistant", "content": "because" }),
            ]
        );
    }

    #[test]
    fn earlier_turn_drops_the_budget_notice_but_the_current_turn_keeps_it() {
        let steps = vec![
            step("question", json!({ "text": "why?" })),
            step("notice", json!({ "text": BUDGET_NOTICE })),
            step("conclusion", json!({ "text": "partial" })),
        ];
        let earlier = earlier_turn(&steps, &HashMap::new());
        assert!(!earlier.iter().any(|m| m["content"] == BUDGET_NOTICE));
        assert_eq!(earlier.len(), 2);
        let current = messages(&steps, &HashMap::new());
        assert!(current.iter().any(|m| m["content"] == BUDGET_NOTICE));
    }

    fn step(kind: &str, payload: Value) -> (String, Value) {
        (kind.to_string(), payload)
    }

    #[test]
    fn brief_steps_render_as_user_then_tool() {
        let compact = HashMap::new();
        let user = messages(&[step("brief", json!({ "text": "brief text" }))], &compact);
        assert_eq!(
            user,
            vec![json!({ "role": "user", "content": "brief text" })]
        );

        let tool = messages(
            &[step(
                "brief",
                json!({ "text": "brief text", "call_id": "c1" }),
            )],
            &compact,
        );
        assert_eq!(
            tool,
            vec![json!({
                "role": "tool",
                "tool_call_id": "c1",
                "content": "brief text"
            })]
        );
    }

    #[test]
    fn source_tools_are_native_until_they_no_longer_fit() {
        let names =
            |specs: &[ToolSpec]| -> Vec<String> { specs.iter().map(|s| s.name.clone()).collect() };
        let (native, listed) = split(&[spec("b"), spec("a")]);
        assert_eq!(names(&native), ["a", "b"], "no meta tool when all fit");
        assert!(listed.is_empty());

        // One gateway exposing everything as a single source, beside a small one.
        let mut specs = big_specs(200);
        specs.push(spec("small"));
        let (native, listed) = split(&specs);
        assert_eq!(native.len(), 128, "the API limit, meta tools included");
        assert!(names(&native).contains(&"small".to_string()));
        assert!(names(&native).contains(&MCP_CALL.to_string()));
        assert_eq!(native.len() - 2 + listed.len(), 201, "no tool is lost");
        assert!(catalog(&listed).contains("  - t199("));

        let mut wide = big_specs(3);
        for spec in &mut wide {
            spec.description = "d".repeat(NATIVE_MAX_CHARS / 2);
        }
        assert_eq!(
            split(&wide).1.len(),
            2,
            "definitions are bounded in size too"
        );
    }

    #[test]
    fn parameters_are_an_object_with_properties() {
        assert_eq!(
            parameters(&json!({ "type": "object" })),
            json!({ "type": "object", "properties": {} })
        );
        let schema = json!({ "properties": { "q": {} }, "anyOf": [{ "required": ["q"] }] });
        assert_eq!(
            parameters(&schema),
            json!({ "type": "object", "properties": { "q": {} } })
        );
    }

    #[test]
    fn old_results_fold_first_and_unread_ones_last() {
        let result = |id: i64| step("tool_result", json!({ "evidence_id": id }));
        let ask = || step("assistant", json!({}));
        let size = |_| (100, 10);
        let run = |steps: &[(String, Value)], limit| {
            let mut ids: Vec<i64> = folded(steps.iter(), size, limit).into_iter().collect();
            ids.sort_unstable();
            ids
        };
        let mut steps = vec![result(1), ask(), result(2), ask(), result(3), ask()];
        assert!(run(&steps, 350).is_empty());

        // The fourth passes the limit: the read ones fold down to half, the new one stays whole.
        steps.push(result(4));
        assert_eq!(run(&steps, 350), [1, 2, 3]);

        // The fold is stable: what comes next does not change it until the limit is passed again.
        steps.extend([ask(), result(5)]);
        assert_eq!(run(&steps, 350), [1, 2, 3]);

        // A batch larger than the limit folds only what it must.
        let batch = [ask(), result(1), result(2), result(3), result(4)];
        assert_eq!(run(&batch, 350), [1]);
    }

    #[test]
    fn catalog_lists_tools_with_optional_marks() {
        let vm = ToolSpec {
            name: "vm__query".into(),
            source: "vm".into(),
            tool: "query".into(),
            description: "Run a query. Long details.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "q": {"type": "string"},
                    "step": {"type": "integer"}
                },
                "required": ["q"]
            }),
            read: true,
        };
        let a = spec("a");

        let text = catalog(&[vm.clone(), a.clone()]);
        assert!(text.contains("- vm:\n  - query(q, step?): Run a query"));
        assert!(text.contains("- s:\n  - a(): d"));
        assert!(text.find("- s:").unwrap() < text.find("- vm:").unwrap());
        assert_eq!(text, catalog(&[vm, a]));

        let internal = ToolSpec {
            name: "memory_search".into(),
            source: String::new(),
            tool: "memory_search".into(),
            description: "d".into(),
            input_schema: serde_json::json!({"type": "object"}),
            read: true,
        };
        assert_eq!(catalog(&[internal]), "");
    }

    fn spec(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.into(),
            source: "s".into(),
            tool: name.into(),
            description: "d".into(),
            input_schema: json!({ "type": "object" }),
            read: false,
        }
    }

    fn big_specs(count: usize) -> Vec<ToolSpec> {
        (0..count)
            .map(|i| ToolSpec {
                name: format!("big__t{i:03}"),
                source: "big".into(),
                tool: format!("t{i:03}"),
                description: "d".into(),
                input_schema: json!({ "type": "object" }),
                read: false,
            })
            .collect()
    }

    #[test]
    fn three_hundred_tools_stay_listed() {
        let text = catalog(&big_specs(300));
        assert!(text.contains("- big:"));
        assert!(text.contains("  - t000("));
        assert!(!text.contains("300 tools"));
    }

    #[test]
    fn a_larger_source_folds_to_one_line() {
        let text = catalog(&big_specs(301));
        assert!(text.contains("- big: 301 tools (call mcp_tools with server only to list them)"));
        assert!(!text.contains("  - t000("));
    }

    #[test]
    fn mcp_tools_without_tools_lists_source() {
        let answer = mcp_tools_answer(&big_specs(21), &json!({ "server": "big" }));
        let lines: Vec<&str> = answer.lines().collect();
        assert_eq!(lines.len(), 21);
        assert!(lines[0].starts_with("  - t000("));
    }

    #[test]
    fn mcp_tools_unknown_server_is_an_error_text() {
        assert_eq!(
            mcp_tools_answer(&big_specs(21), &json!({ "server": "nope" })),
            "unknown server"
        );
    }

    #[test]
    fn mcp_tools_with_tools_returns_schemas() {
        let answer = mcp_tools_answer(
            &big_specs(21),
            &json!({ "server": "big", "tools": ["t001", "zz"] }),
        );
        let parsed: Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(parsed[0]["name"], "t001");
        assert!(parsed[0]["input_schema"].is_object());
        assert_eq!(parsed[1]["error"], "unknown tool");
    }

    #[test]
    fn messages_rebuild_from_steps() {
        let steps = vec![
            step("question", json!({ "text": "why?" })),
            step(
                "assistant",
                json!({ "content": "", "tool_calls": [
                    { "id": "a", "name": "s__x", "arguments": "{}" },
                    { "id": "b", "name": "s__y", "arguments": "{}" },
                    { "id": "c", "name": "s__x", "arguments": "{}" },
                    { "id": "d", "name": "s__z", "arguments": "{" },
                    { "id": "e", "name": "s__w", "arguments": "{}" },
                ]}),
            ),
            step(
                "tool_result",
                json!({ "call_id": "a", "name": "s__x", "evidence_id": 7, "raw_chars": 3, "truncated": false }),
            ),
            step(
                "tool_error",
                json!({ "call_id": "b", "name": "s__y", "message": "timed out" }),
            ),
            step(
                "repeat",
                json!({ "call_id": "c", "name": "s__x", "evidence_id": 7 }),
            ),
            step(
                "tool_error",
                json!({ "call_id": "d", "name": "s__z", "message": "invalid arguments" }),
            ),
            step(
                "rejected",
                json!({ "call_id": "e", "name": "s__w", "reason": "not available" }),
            ),
            step("notice", json!({ "text": "budget reached" })),
            step(
                "conclusion",
                json!({ "text": "done [E-7]", "unsupported": [] }),
            ),
        ];
        let compact = HashMap::from([(7, "Evidence E-7 from s/x:\nbody".to_string())]);

        let out = messages(&steps, &compact);

        assert_eq!(
            out.len(),
            9,
            "the conclusion is the closing assistant message"
        );
        assert_eq!(
            out[0],
            json!({ "role": "user", "content": question_text(&json!({ "text": "why?" })) })
        );
        assert_eq!(out[1]["tool_calls"][0]["function"]["name"], "s__x");
        assert_eq!(out[1]["tool_calls"][0]["type"], "function");
        assert_eq!(
            out[2],
            json!({ "role": "tool", "tool_call_id": "a", "content": "Evidence E-7 from s/x:\nbody" })
        );
        assert_eq!(out[3]["content"], "Error: timed out");
        assert_eq!(
            out[4]["content"],
            "Already collected as E-7; reuse that evidence, or read its raw lines with evidence_search."
        );
        assert_eq!(out[5]["content"], "Error: invalid arguments");
        assert_eq!(out[6]["content"], "Error: not available");
        assert_eq!(
            out[7],
            json!({ "role": "user", "content": "budget reached" })
        );
        assert_eq!(
            out[8],
            json!({ "role": "assistant", "content": "done [E-7]" })
        );
    }

    #[test]
    fn prefix_is_byte_identical_across_turns() {
        let unsorted = [spec("b"), spec("a")];
        let first = tools_json(&unsorted).to_string();
        assert_eq!(first, tools_json(&[spec("a"), spec("b")]).to_string());
        assert!(first.find("\"a\"").unwrap_or(usize::MAX) < first.find("\"b\"").unwrap_or(0));

        let one = vec![step("question", json!({ "text": "q" }))];
        let mut two = one.clone();
        two.push(step("notice", json!({ "text": "n" })));
        let a = serde_json::to_string(&messages(&one, &HashMap::new())).unwrap_or_default();
        let b = serde_json::to_string(&messages(&two, &HashMap::new())).unwrap_or_default();
        assert!(
            b.starts_with(a.trim_end_matches(']')),
            "earlier turns are a literal prefix"
        );
    }

    #[test]
    fn question_text_appends_the_frozen_map() {
        let payload = json!({ "text": "q", "connectors": ["a"], "map": "Environment map:\n- x" });
        assert_eq!(
            question_text(&payload),
            "q\n\nSources enabled for this turn: a.\n\nEnvironment map:\n- x"
        );
        let empty = json!({ "text": "q", "connectors": ["a"], "map": "" });
        assert_eq!(
            question_text(&empty),
            "q\n\nSources enabled for this turn: a."
        );
    }

    #[test]
    fn question_text_warns_when_the_map_is_empty() {
        let payload = json!({ "text": "q", "connectors": ["a"], "map_empty": true });
        assert!(question_text(&payload).ends_with(EMPTY_MAP_NOTICE));
        let plain = json!({ "text": "q", "connectors": ["a"] });
        assert!(!question_text(&plain).contains(EMPTY_MAP_NOTICE));
    }

    #[test]
    fn question_text_appends_leads() {
        let payload = json!({
            "text": "q", "connectors": ["a"], "map": "Environment map:\n- x",
            "leads": "Leads (confidence computed by the platform):\n- L-1 [open, hypothesis] t",
        });
        assert_eq!(
            question_text(&payload),
            "q\n\nSources enabled for this turn: a.\n\nEnvironment map:\n- x\n\nLeads (confidence computed by the platform):\n- L-1 [open, hypothesis] t"
        );
        let no_map = json!({ "text": "q", "connectors": ["a"], "leads": "Leads:\n- L-1" });
        assert_eq!(
            question_text(&no_map),
            "q\n\nSources enabled for this turn: a.\n\nLeads:\n- L-1"
        );
    }

    #[test]
    fn no_leads_turn_unchanged() {
        let plain = json!({ "text": "q", "connectors": ["a"], "map": "Environment map:\n- x" });
        let empty = json!({ "text": "q", "connectors": ["a"], "map": "Environment map:\n- x", "leads": "" });
        assert_eq!(question_text(&plain), question_text(&empty));
        assert_eq!(
            question_text(&plain),
            "q\n\nSources enabled for this turn: a.\n\nEnvironment map:\n- x"
        );
    }

    #[test]
    fn data_cutoff_names_the_local_time() {
        let local = serde_json::json!({
            "asked_at": "2026-11-15T12:02:00Z",
            "utc_offset": 60
        });
        assert_eq!(
            data_cutoff(&local).as_deref(),
            Some(
                "Data read up to 2026-11-15T13:02:00+01:00 (time of the question); nothing later is known."
            )
        );

        let utc_only = serde_json::json!({
            "asked_at": "2026-11-13T05:40:19Z"
        });
        assert_eq!(
            data_cutoff(&utc_only).as_deref(),
            Some("Data read up to 2026-11-13T05:40:19Z UTC; nothing later is known.")
        );
    }

    #[test]
    fn question_carries_the_time_it_was_asked() {
        let payload =
            json!({ "text": "q", "connectors": ["a"], "asked_at": "2026-11-13T05:40:19Z" });
        assert_eq!(
            question_text(&payload),
            "q\n\nSources enabled for this turn: a. Asked at 2026-11-13T05:40:19Z (UTC). This is the current time: no source holds data after it, so a period reaching past it ends there; never state a value or an event dated after it."
        );
    }

    #[test]
    fn question_carries_the_asker_local_time() {
        let payload = json!({
            "text": "q",
            "connectors": ["a"],
            "asked_at": "2026-11-15T12:02:00Z",
            "utc_offset": 60
        });
        assert_eq!(
            question_text(&payload),
            "q\n\nSources enabled for this turn: a. Asked at 2026-11-15T12:02:00Z (UTC), 2026-11-15T13:02:00+01:00 in the asker's time zone: a time the question gives without a zone is in that zone, and the answer gives times in it. This is the current time: no source holds data after it, so a period reaching past it ends there; never state a value or an event dated after it."
        );

        let payload = json!({
            "text": "q",
            "connectors": ["a"],
            "asked_at": "2026-11-15T12:02:00Z",
            "utc_offset": -300
        });
        assert!(question_text(&payload).contains("2026-11-15T07:02:00-05:00"));

        let payload = json!({
            "text": "q",
            "connectors": ["a"],
            "asked_at": "2026-11-15T12:02:00Z",
            "utc_offset": 900
        });
        assert_eq!(
            question_text(&payload),
            "q\n\nSources enabled for this turn: a. Asked at 2026-11-15T12:02:00Z (UTC). This is the current time: no source holds data after it, so a period reaching past it ends there; never state a value or an event dated after it."
        );

        let payload = json!({
            "text": "q",
            "connectors": ["a"],
            "asked_at": "2026-11-15T12:02:00Z",
            "utc_offset": "60"
        });
        assert_eq!(
            question_text(&payload),
            "q\n\nSources enabled for this turn: a. Asked at 2026-11-15T12:02:00Z (UTC). This is the current time: no source holds data after it, so a period reaching past it ends there; never state a value or an event dated after it."
        );
    }

    #[test]
    fn memory_step_becomes_a_tool_message() {
        let steps = vec![step(
            "memory",
            json!({ "call_id": "m1", "name": "memory_search", "text": "2 entries" }),
        )];
        assert_eq!(
            messages(&steps, &HashMap::new()),
            vec![json!({ "role": "tool", "tool_call_id": "m1", "content": "2 entries" })]
        );
    }

    const NO_SOURCE: &str = "No source is enabled for this turn: if the question needs data from a system, say so and that sources can be enabled in the Connectors panel.";

    #[test]
    fn question_names_the_enabled_sources() {
        assert_eq!(
            question_text(&json!({ "text": "q", "connectors": ["grafana", "loki"] })),
            "q\n\nSources enabled for this turn: grafana, loki."
        );
        let none = format!("q\n\n{NO_SOURCE}");
        assert_eq!(
            question_text(&json!({ "text": "q", "connectors": [] })),
            none
        );
        assert_eq!(question_text(&json!({ "text": "q" })), none);
    }

    #[test]
    fn orphan_tool_calls_are_closed() {
        let call = |id: &str| json!({ "id": id, "type": "function", "function": { "name": "n", "arguments": "{}" } });
        let assistant =
            json!({ "role": "assistant", "content": "", "tool_calls": [call("a"), call("b")] });
        let answered = json!({ "role": "tool", "tool_call_id": "a", "content": "ok" });
        let user = json!({ "role": "user", "content": "next" });

        let out = close_orphans(vec![assistant.clone(), answered.clone(), user.clone()]);
        assert_eq!(
            out,
            vec![
                assistant.clone(),
                answered.clone(),
                json!({ "role": "tool", "tool_call_id": "b", "content": "Not run: the turn ended before this call." }),
                user.clone(),
            ]
        );

        let b = json!({ "role": "tool", "tool_call_id": "b", "content": "ok" });
        let full = vec![assistant, answered, b, user];
        assert_eq!(close_orphans(full.clone()), full);
    }

    #[test]
    fn turn_one_is_a_prefix_of_turn_two() {
        let compact = HashMap::from([(1, "Evidence E-1 from s/x:\nbody".to_string())]);
        let request_one = vec![
            step(
                "question",
                json!({ "text": "q1", "connectors": ["s"], "map": "Environment map:\n- x" }),
            ),
            step(
                "assistant",
                json!({ "content": "", "tool_calls": [{ "id": "a", "name": "s__x", "arguments": "{}" }] }),
            ),
            step(
                "tool_result",
                json!({ "call_id": "a", "name": "s__x", "evidence_id": 1 }),
            ),
        ];
        let mut turn_one = request_one.clone();
        turn_one.push(step(
            "assistant",
            json!({ "content": "done [E-1]", "tool_calls": [] }),
        ));
        turn_one.push(step(
            "conclusion",
            json!({ "text": "done [E-1]", "unsupported": [] }),
        ));
        let turn_two = vec![step("question", json!({ "text": "q2" }))];

        let sent_one = serde_json::to_string(&messages(&request_one, &compact)).unwrap_or_default();
        let mut sent_two = close_orphans(messages(&turn_one, &compact));
        sent_two.extend(messages(&turn_two, &compact));
        let sent_two = serde_json::to_string(&sent_two).unwrap_or_default();
        assert!(sent_two.starts_with(sent_one.trim_end_matches(']')));
    }

    #[test]
    fn cached_result_says_so() {
        let compact = HashMap::from([(7, "body".to_string())]);
        let render = |payload: Value| {
            let steps = vec![step("tool_result", payload)];
            messages(&steps, &compact)[0]["content"].clone()
        };
        let plain = json!({ "call_id": "a", "name": "s__x", "evidence_id": 7 });
        assert_eq!(render(plain), "body");
        let hit = json!({
            "call_id": "a", "name": "s__x", "evidence_id": 7,
            "cached_at": "2026-11-12T10:00:00+00:00",
        });
        assert_eq!(
            render(hit),
            "Served from the source cache, fetched at 2026-11-12T10:00:00+00:00.\nbody"
        );
    }
}

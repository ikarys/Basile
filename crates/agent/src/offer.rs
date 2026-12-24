//! The tools a run offers the model, and how they are described to it.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// One tool a run may call, frozen at case start.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    /// Name offered to the model: `<source>__<tool>`.
    pub name: String,
    pub source: String,
    pub tool: String,
    pub description: String,
    /// JSON Schema of the arguments, as the (untrusted) server declared it.
    pub input_schema: serde_json::Value,
    /// A read tool, whose answers the source cache may serve. Snapshots stored before the
    /// cache existed lack it and are never cached.
    #[serde(default)]
    pub read: bool,
}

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

/// The source tool a call reaches, by its own name or through `mcp_call`, and the arguments to
/// send. `None` for any other name: nothing outside the run's frozen toolset can be called.
pub fn target<'a>(
    specs: &'a [ToolSpec],
    name: &str,
    args: &Value,
) -> Option<(&'a ToolSpec, Value)> {
    if name != MCP_CALL {
        return specs
            .iter()
            .find(|s| s.name == name)
            .map(|s| (s, args.clone()));
    }
    let inner = match &args["arguments"] {
        // Some models write the nested object as a string.
        Value::String(text) => serde_json::from_str(text).unwrap_or(Value::Null),
        other => other.clone(),
    };
    let spec = specs
        .iter()
        .find(|s| args["server"] == s.source.as_str() && args["tool"] == s.tool.as_str())?;
    Some((spec, if inner.is_object() { inner } else { json!({}) }))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_reaches_only_a_tool_of_the_set() {
        let specs = [spec("search")];
        let source = specs[0].source.as_str();
        let through = |arguments: Value| {
            let args = json!({ "server": source, "tool": specs[0].tool, "arguments": arguments });
            target(&specs, MCP_CALL, &args).map(|(_, args)| args)
        };
        assert_eq!(through(json!({ "q": "x" })), Some(json!({ "q": "x" })));
        assert_eq!(through(json!("{\"q\": \"x\"}")), Some(json!({ "q": "x" })));
        assert_eq!(through(json!(null)), Some(json!({})));
        assert!(target(&specs, "search", &json!({})).is_some());
        assert!(target(&specs, "delete", &json!({})).is_none());
        let other = json!({ "server": source, "tool": "delete" });
        assert!(target(&specs, MCP_CALL, &other).is_none());
    }

    #[test]
    fn definitions_do_not_depend_on_the_order_of_the_set() {
        let sent = |names: [&str; 2]| tools_json(&names.map(spec)).to_string();
        assert_eq!(sent(["b", "a"]), sent(["a", "b"]));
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
}

//! Toolset building: what a run may call, frozen when its case is opened.
//!
//! A run only ever sees the toolset snapshotted at that point, so a changed policy or a
//! prompt-injected tool name cannot widen what a running case may call.

use basile_connectors::mcp::McpTool;
use basile_domain::memory::{
    ENTITY_MAX_CHARS, MapAlias, MapEntity, MapNote, MapRelation, NOTE_MAX_CHARS,
    PROPOSE_MAX_ENTRIES, QUERY_MAX_CHARS, REASON_MAX_CHARS, SELECTOR_MAX_CHARS, render_map,
};
use basile_domain::proposal::RULE_CHANGES;
use basile_domain::tools::{self, Layer, Switches, ToolCategory, ToolInfo};
use basile_store::tool_policy::ToolRow;
use basile_store::{map, relations, tool_policy};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use uuid::Uuid;

use crate::Precinct;
pub use basile_agent::offer::ToolSpec;

/// Names of the tools usable under the given layers, for the agent runtime.
///
/// Unlisted tools are never usable. A `None` team means the source is not shared with it.
pub fn effective_set(
    catalog: &[ToolRow],
    ceiling: &Layer,
    team: Option<&Layer>,
    playbook: Option<&[ToolCategory]>,
    read_only: bool,
) -> Vec<String> {
    catalog
        .iter()
        .filter(|row| row.listed)
        .filter(|row| tools::effective(&info(row), ceiling, team, playbook, read_only))
        .map(|row| row.name.clone())
        .collect()
}

/// The policy view of a catalog row.
pub fn info(row: &ToolRow) -> ToolInfo {
    ToolInfo {
        name: row.name.clone(),
        category: row.category(),
        reviewed: row.reviewed,
    }
}

/// With no ceiling stored nothing is allowed: a source is dark until a platform admin opens it.
pub fn closed() -> Layer {
    Layer {
        switches: Switches {
            read: false,
            write: false,
            destructive: false,
        },
        overrides: BTreeMap::new(),
    }
}

/// Separates the source id from the tool name in the name the model sees. Source ids never
/// contain an underscore, so the first `__` splits unambiguously.
const SEPARATOR: &str = "__";

/// A listed tool is untrusted input that is sent to the model on every turn, so its size is capped.
const DESCRIPTION_MAX_CHARS: usize = 4_000;
const SCHEMA_MAX_CHARS: usize = 20_000;
/// Longest description inside a schema, shortened step by step until the schema fits.
const SCHEMA_DESCRIPTION_CHARS: [usize; 3] = [1_000, 160, 0];

/// Function names must be `^[A-Za-z0-9_-]{1,64}$` for OpenAI-compatible APIs.
fn function_safe(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Schema nodes drop non-essential keys and shorten descriptions; name maps keep their keys.
fn compact_schema(value: serde_json::Value, max: usize) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, val) in map {
                if matches!(
                    key.as_str(),
                    "title" | "pattern" | "examples" | "$schema" | "$comment"
                ) {
                    continue;
                }

                // These values are name -> schema maps, not schema nodes themselves.
                if matches!(
                    key.as_str(),
                    "properties" | "patternProperties" | "$defs" | "definitions"
                ) {
                    match val {
                        serde_json::Value::Object(children) => {
                            let mut child_map = serde_json::Map::new();
                            for (name, child) in children {
                                child_map.insert(name, compact_schema(child, max));
                            }
                            out.insert(key, serde_json::Value::Object(child_map));
                        }
                        other => {
                            out.insert(key, compact_schema(other, max));
                        }
                    }
                    continue;
                }

                if key == "description" {
                    match val {
                        serde_json::Value::String(s) => {
                            out.insert(
                                key,
                                serde_json::Value::String(s.chars().take(max).collect()),
                            );
                        }
                        other => {
                            out.insert(key, compact_schema(other, max));
                        }
                    }
                    continue;
                }

                out.insert(key, compact_schema(val, max));
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(|v| compact_schema(v, max)).collect())
        }
        other => other,
    }
}

/// An oversized schema loses its descriptions before its parameters; one still too large without
/// them is replaced by an open object rather than cut, which would be invalid.
fn capped_schema(schema: &serde_json::Value) -> serde_json::Value {
    SCHEMA_DESCRIPTION_CHARS
        .into_iter()
        .map(|max| compact_schema(schema.clone(), max))
        .find(|s| s.to_string().chars().count() <= SCHEMA_MAX_CHARS)
        .unwrap_or_else(|| serde_json::json!({ "type": "object" }))
}

/// `<source>__<tool>`, made acceptable to the model API when it is not: a gateway prefixes its
/// tool names, so the plain form can pass 64 characters or hold a dot. A hash keeps it unique.
fn function_name(source: &str, tool: &str) -> String {
    let plain = format!("{source}{SEPARATOR}{tool}");
    if function_safe(&plain) {
        return plain;
    }
    let hash = format!("{:x}", Sha256::digest(plain.as_bytes()));
    let safe: String = plain
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(55)
        .collect();
    format!("{safe}_{}", &hash[..8])
}

/// Turn the tools a source lists into specs, keeping only the allowed ones.
fn build_specs(source: &str, listed: Vec<McpTool>, allowed: &[(String, bool)]) -> Vec<ToolSpec> {
    listed
        .into_iter()
        .filter_map(|tool| {
            let read = allowed.iter().find(|(name, _)| *name == tool.name)?.1;
            Some(ToolSpec {
                name: function_name(source, &tool.name),
                source: source.to_string(),
                tool: tool.name,
                description: tool
                    .description
                    .chars()
                    .take(DESCRIPTION_MAX_CHARS)
                    .collect(),
                input_schema: capped_schema(&tool.input_schema),
                read,
            })
        })
        .collect()
}

/// Pair each allowed tool name with whether its category is read.
fn with_read(catalog: &[ToolRow], allowed: Vec<String>) -> Vec<(String, bool)> {
    allowed
        .into_iter()
        .map(|name| {
            let read = catalog
                .iter()
                .any(|row| row.name == name && row.category() == ToolCategory::Read);
            (name, read)
        })
        .collect()
}

/// The tool names of `server_id` that the platform ceiling, the team layer and read-only mode
/// all allow, or `None` when the source is not shared with the team or nothing is allowed.
async fn effective_tools(
    p: &Precinct,
    team_id: Uuid,
    server_id: &str,
) -> anyhow::Result<Option<Vec<(String, bool)>>> {
    let mut conn = basile_store::acquire(&p.pool).await?;
    let Some(team) = tool_policy::layer(&mut conn, Some(team_id), server_id).await? else {
        return Ok(None);
    };
    let ceiling = tool_policy::layer(&mut conn, None, server_id)
        .await?
        .unwrap_or_else(closed);
    let catalog = tool_policy::catalog(&mut conn, server_id).await?;
    let allowed = effective_set(&catalog, &ceiling, Some(&team), None, p.read_only_mode);
    let allowed = with_read(&catalog, allowed);
    Ok((!allowed.is_empty()).then_some(allowed))
}

/// Whether `team_id` may offer `source` to a turn. The server is not called.
pub async fn offers(p: &Precinct, team_id: Uuid, source: &str) -> anyhow::Result<bool> {
    Ok(effective_tools(p, team_id, source).await?.is_some())
}

/// The sources a team may offer a turn, as `(id, name)` sorted by name: those it shares with a
/// non-empty effective tool set. The servers are not called.
pub async fn available_connectors(
    p: &Precinct,
    team_id: Uuid,
) -> anyhow::Result<Vec<(String, String)>> {
    let mut found = Vec::new();
    for server in p.mcp.snapshot().iter() {
        if effective_tools(p, team_id, &server.id).await?.is_some() {
            found.push((server.id.clone(), server.name.clone()));
        }
    }
    found.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(found)
}

/// The tools a team's run may call: per chosen source, the tools that the platform ceiling, the
/// team layer and read-only mode all allow, and that the source lists right now. Sorted by name
/// so the prompt prefix is stable. No `connectors` means no tools.
///
/// A source that cannot be reached, or an OAuth source with no usable connection for
/// `requester` (their own, else the shared one), is left out; the run then simply has fewer tools.
pub async fn snapshot_toolset(
    p: &Precinct,
    team_id: Uuid,
    connectors: &[String],
    requester: Option<Uuid>,
) -> anyhow::Result<Vec<ToolSpec>> {
    let mut specs = Vec::new();
    for server in p
        .mcp
        .snapshot()
        .iter()
        .filter(|s| connectors.contains(&s.id))
    {
        let Some(allowed) = effective_tools(p, team_id, &server.id).await? else {
            continue;
        };
        match server.for_requester(requester).list_tools().await {
            Ok(listed) => specs.extend(build_specs(&server.id, listed, &allowed)),
            Err(_) => {
                tracing::warn!(source = %server.id, "source unreachable, left out of the toolset")
            }
        }
    }
    specs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(specs)
}

/// The tools of a discovery run: per chosen source, the read-only tools the platform ceiling
/// allows (read-only is forced whatever the global mode, since discovery only observes) and the
/// source lists right now, plus the discovery memory tools, sorted by name. The second value is
/// the chosen sources that could not be listed, `requester` as in `snapshot_toolset`.
pub async fn discovery_toolset(
    p: &Precinct,
    connectors: &[String],
    requester: Option<Uuid>,
) -> anyhow::Result<(Vec<ToolSpec>, Vec<String>)> {
    let mut specs = Vec::new();
    let mut unreachable = Vec::new();
    for server in p
        .mcp
        .snapshot()
        .iter()
        .filter(|s| connectors.contains(&s.id))
    {
        let allowed = {
            let mut conn = basile_store::acquire(&p.pool).await?;
            let ceiling = tool_policy::layer(&mut conn, None, &server.id)
                .await?
                .unwrap_or_else(closed);
            let catalog = tool_policy::catalog(&mut conn, &server.id).await?;
            // `effective` returns false without a team layer; the ceiling stands in for it.
            let allowed = effective_set(&catalog, &ceiling, Some(&ceiling), None, true);
            with_read(&catalog, allowed)
        };
        if allowed.is_empty() {
            continue;
        }
        match server.for_requester(requester).list_tools().await {
            Ok(listed) => specs.extend(build_specs(&server.id, listed, &allowed)),
            Err(_) => {
                tracing::warn!(source = %server.id, "source unreachable, left out of the discovery");
                unreachable.push(server.id.clone());
            }
        }
    }
    specs.extend(memory_tools(ToolKit::Discovery));
    specs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok((specs, unreachable))
}

/// Which internal memory tools a run is offered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolKit {
    /// An investigation: search, evidence search, relate, forget, remember and the lead tools.
    Ask,
    /// A discovery run: search, evidence search, relate, forget, propose and propose_label.
    Discovery,
    /// An alert analysis: the investigation tools plus propose_rule.
    Alert,
}

fn memory_spec(name: &str, description: &str, input_schema: serde_json::Value) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        source: String::new(),
        tool: name.into(),
        description: description.into(),
        input_schema,
        read: false,
    }
}

fn lead_tools() -> [ToolSpec; 3] {
    use serde_json::json;
    [
        memory_spec(
            "lead_open",
            "Open a lead: one hypothesis about the cause, in a short title. Optionally weigh admitted evidence for or against it in `links` and decide it with `status` and `reason`, in the same call. Returns its line, with the id L-<n>.",
            json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "minLength": 1, "maxLength": 200 },
                    "links": {
                        "type": "array",
                        "maxItems": 50,
                        "items": {
                            "type": "object",
                            "properties": {
                                "evidence_id": { "type": "integer" },
                                "stance": { "type": "string", "enum": ["for", "against"] },
                                "strength": { "type": "string", "enum": ["weak", "moderate", "strong"] },
                            },
                            "required": ["evidence_id", "stance", "strength"],
                        },
                    },
                    "status": { "type": "string", "enum": ["supported", "refuted"] },
                    "reason": { "type": "string", "minLength": 1, "maxLength": 500 },
                },
                "required": ["title"],
            }),
        ),
        memory_spec(
            "lead_link",
            "Weigh one piece of admitted evidence of this case for or against a lead. Linking the same pair again replaces the weight.",
            json!({
                "type": "object",
                "properties": {
                    "lead_id": { "type": "integer" },
                    "evidence_id": { "type": "integer" },
                    "stance": { "type": "string", "enum": ["for", "against"] },
                    "strength": { "type": "string", "enum": ["weak", "moderate", "strong"] },
                },
                "required": ["lead_id", "evidence_id", "stance", "strength"],
            }),
        ),
        memory_spec(
            "lead_set",
            "Decide a lead as supported (needs evidence linked for it) or refuted, with the reason.",
            json!({
                "type": "object",
                "properties": {
                    "lead_id": { "type": "integer" },
                    "status": { "type": "string", "enum": ["supported", "refuted"] },
                    "reason": { "type": "string", "minLength": 1, "maxLength": 500 },
                },
                "required": ["lead_id", "status", "reason"],
            }),
        ),
    ]
}

/// The platform's own tools, which are never sent to an MCP server. Their `source` is empty,
/// which is how the run loop tells them apart; their names contain no `__`.
pub fn memory_tools(kit: ToolKit) -> Vec<ToolSpec> {
    use serde_json::json;
    let search = memory_spec(
        "memory_search",
        "Search the environment map (known selectors and source notes whose entity name, selector or text contains the query) and your team's archived cases (past questions and their retained lead).",
        json!({
            "type": "object",
            "properties": { "query": { "type": "string", "maxLength": QUERY_MAX_CHARS } },
            "required": ["query"],
        }),
    );
    let entry = json!({
        "type": "object",
        "properties": {
            "entity": { "type": "string", "maxLength": ENTITY_MAX_CHARS },
            "kind": { "type": "string", "enum": ["service", "namespace", "app", "team", "host", "database", "other"] },
            "source": { "type": "string", "description": "The source id as written in the catalog, without the tool name." },
            "selector": { "type": "string", "maxLength": SELECTOR_MAX_CHARS, "description": "The query or selector exactly as sent in that call, copied from its arguments: no comment, no value, no label list." },
            "evidence_id": { "type": "integer", "description": "The call that used this selector and returned data." },
        },
        "required": ["entity", "kind", "source", "selector", "evidence_id"],
    });
    let evidence = basile_agent::evidence::spec();
    let relate = memory_spec(
        "memory_relate",
        "Records a relation between two entities of the map, read \"from <relation> to\"; for named_by the from is the job and the to is the app. signal content means the two names appear together in the cited evidence (the platform recounts it); signal name means similar names; cite the evidence of the listing that showed them.",
        json!({
            "type": "object",
            "properties": {
                "from": {
                    "type": "object",
                    "properties": {
                        "entity": {
                            "type": "string",
                            "maxLength": ENTITY_MAX_CHARS
                        },
                        "kind": {
                            "type": "string",
                            "enum": [
                                "service",
                                "namespace",
                                "app",
                                "team",
                                "host",
                                "database",
                                "cluster",
                                "job",
                                "index",
                                "alert_rule",
                                "other"
                            ]
                        }
                    },
                    "required": ["entity", "kind"]
                },
                "relation": {
                    "type": "string",
                    "enum": ["runs_in", "named_by", "ships_to", "targets"]
                },
                "to": {
                    "type": "object",
                    "properties": {
                        "entity": {
                            "type": "string",
                            "maxLength": ENTITY_MAX_CHARS
                        },
                        "kind": {
                            "type": "string",
                            "enum": [
                                "service",
                                "namespace",
                                "app",
                                "team",
                                "host",
                                "database",
                                "cluster",
                                "job",
                                "index",
                                "alert_rule",
                                "other"
                            ]
                        }
                    },
                    "required": ["entity", "kind"]
                },
                "signal": {
                    "type": "string",
                    "enum": ["content", "name"]
                },
                "evidence_id": {
                    "type": "integer"
                }
            },
            "required": ["from", "relation", "to", "signal", "evidence_id"]
        }),
    );
    let forget = memory_spec(
        "memory_forget",
        "Report that a map entry (alias_id) or a relation (relation_id) proved wrong. Give exactly one.",
        json!({
            "type": "object",
            "properties": {
                "alias_id": { "type": "integer" },
                "relation_id": { "type": "integer" },
                "reason": {
                    "type": "string",
                    "maxLength": REASON_MAX_CHARS
                }
            }
        }),
    );
    let mut tools = vec![search, evidence, relate, forget];
    match kit {
        ToolKit::Ask | ToolKit::Alert => {
            tools.extend(lead_tools());
            tools.push(memory_spec(
                "memory_remember",
                "Store a selector that worked. Cite the evidence of the successful call that used it.",
                entry,
            ));
            if kit == ToolKit::Alert {
                tools.push(memory_spec(
                    "propose_rule",
                    "Suggest a change to the alerting rule behind an alert that fires too often, too late or without cause; cite the evidence that names the rule, such as the recurrence counts; a human decides.",
                    json!({
                        "type": "object",
                        "properties": {
                            "alertname": { "type": "string", "maxLength": 200 },
                            "change": { "type": "string", "enum": RULE_CHANGES },
                            "suggestion": { "type": "string", "maxLength": 500 },
                            "reason": { "type": "string", "maxLength": 500 },
                            "evidence_id": { "type": "integer" }
                        },
                        "required": ["alertname", "change", "suggestion", "reason", "evidence_id"]
                    }),
                ));
            }
        }
        ToolKit::Discovery => tools.extend([
            memory_spec(
                "memory_propose",
                "Record what you found: map entries, each citing the evidence of the call that returned it, and a note per source.",
                json!({
                    "type": "object",
                    "properties": {
                        "entries": { "type": "array", "maxItems": PROPOSE_MAX_ENTRIES, "items": entry },
                        "notes": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "source": { "type": "string" },
                                    "body": { "type": "string", "maxLength": NOTE_MAX_CHARS },
                                },
                                "required": ["source", "body"],
                            },
                        },
                    },
                }),
            ),
            memory_spec(
                "propose_label",
                "Suggest a label or tag a human should add on a resource so it can be found by name; cite the evidence of the call that showed the resource; a human decides.",
                json!({
                    "type": "object",
                    "properties": {
                        "source": { "type": "string" },
                        "target": { "type": "string", "maxLength": 200 },
                        "key": { "type": "string", "maxLength": 63 },
                        "value": { "type": "string", "maxLength": 200 },
                        "reason": { "type": "string", "maxLength": 500 },
                        "evidence_id": { "type": "integer" }
                    },
                    "required": ["source", "target", "key", "value", "reason", "evidence_id"]
                }),
            ),
        ]),
    }
    tools
}

/// Add the memory tools of `kit` to a snapshot that has at least one connector, keeping the
/// name order the prompt prefix relies on.
pub fn with_memory_tools(
    mut toolset: Vec<ToolSpec>,
    connectors: &[String],
    kit: ToolKit,
) -> Vec<ToolSpec> {
    if !connectors.is_empty() {
        toolset.extend(memory_tools(kit));
        toolset.sort_by(|a, b| a.name.cmp(&b.name));
    }
    toolset
}

/// What a turn of `kind` on `connectors` starts with: its frozen toolset, and what the platform
/// tells the model about those sources. `requester` as in [`snapshot_toolset`].
pub async fn turn_setup(
    p: &Precinct,
    kind: &str,
    team_id: Uuid,
    connectors: &[String],
    requester: Option<Uuid>,
) -> anyhow::Result<(Vec<ToolSpec>, String)> {
    let toolset = snapshot_toolset(p, team_id, connectors, requester).await?;
    let declaration = p
        .declaration(kind)
        .ok_or_else(|| anyhow::anyhow!("no component for {kind}"))?;
    if declaration.agent {
        return Ok((toolset, source_instructions(p, connectors).await?));
    }
    Ok((
        with_memory_tools(toolset, connectors, declaration.tool_kit),
        map_for(p, connectors).await?,
    ))
}

/// What people wrote about how to query `connectors`, and the argument values that split a
/// source's data. Notes proposed by a model are left out until someone confirms them: they
/// come from tool output, and would instruct every later run.
async fn source_instructions(p: &Precinct, connectors: &[String]) -> anyhow::Result<String> {
    let notes = {
        let mut conn = basile_store::acquire(&p.pool).await?;
        map::notes(&mut conn, connectors).await?
    };
    let servers = p.mcp.snapshot();
    let mut out = String::new();
    for id in connectors {
        let note = notes
            .iter()
            .find(|n| n.source == *id && n.status == "confirmed")
            .map(|n| n.body.trim().to_string());
        let split = servers
            .iter()
            .find(|s| s.id == *id)
            .and_then(|s| s.fan_out())
            .map(|f| {
                format!(
                    "The argument `{}` selects separate data: {}. Query every one of them before you call something absent.",
                    f.argument,
                    f.values.iter().map(|v| format!("`{v}`")).collect::<Vec<_>>().join(", ")
                )
            });
        let lines: Vec<String> = note.into_iter().chain(split).collect();
        if !lines.is_empty() {
            out.push_str(&format!("\n\n### {id}\n{}", lines.join("\n")));
        }
    }
    if !out.is_empty() {
        out.insert_str(0, "How the team wants its sources queried:");
    }
    Ok(out)
}

/// The environment map of `connectors` rendered for the prompt: confirmed and learned selectors
/// plus source notes. Empty when there is nothing to show. The store already drops rejected and
/// evicted entries.
pub async fn map_for(p: &Precinct, connectors: &[String]) -> anyhow::Result<String> {
    let mut conn = basile_store::acquire(&p.pool).await?;
    let aliases = map::usable(&mut conn, connectors).await?;
    let notes = map::notes(&mut conn, connectors).await?;
    let mut entities: BTreeMap<(String, String), MapEntity> = BTreeMap::new();
    for alias in aliases {
        let key = (alias.entity.clone(), alias.kind.clone());
        entities
            .entry(key)
            .or_insert_with(|| MapEntity {
                name: alias.entity,
                kind: alias.kind,
                aliases: Vec::new(),
                relations: Vec::new(),
            })
            .aliases
            .push(MapAlias {
                source: alias.source,
                selector: alias.selector,
                confirmed: alias.status == "confirmed",
            });
    }
    for r in relations::usable(&mut conn).await? {
        let from_key = (r.from_name.clone(), r.from_kind.clone());
        let to_key = (r.to_name.clone(), r.to_kind.clone());
        if !entities.contains_key(&to_key) {
            continue;
        }
        if let Some(entity) = entities.get_mut(&from_key) {
            entity.relations.push(MapRelation {
                kind: r.kind,
                other: format!("{} {}", r.to_kind, r.to_name),
                support: r.support,
                confirmed: r.status == "confirmed",
                signal: r.signal,
            });
        }
    }
    let entities: Vec<MapEntity> = entities.into_values().collect();
    let notes: Vec<MapNote> = notes
        .into_iter()
        .map(|n| MapNote {
            source: n.source,
            body: n.body,
        })
        .collect();
    Ok(render_map(&entities, &notes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str) -> McpTool {
        McpTool {
            name: name.into(),
            description: String::new(),
            read_only_hint: Some(true),
            destructive_hint: None,
            input_schema: serde_json::json!({ "type": "object" }),
        }
    }

    #[test]
    fn names_the_model_api_refuses_are_rewritten_not_dropped() {
        let long = "azure-".to_string() + &"x".repeat(80);
        let listed = vec![
            tool("ok_tool"),
            tool("logs.search"),
            tool("logs search"),
            tool(&long),
            tool(&format!("{long}y")),
        ];
        let allowed: Vec<(String, bool)> = listed.iter().map(|t| (t.name.clone(), true)).collect();
        let specs = build_specs("src", listed, &allowed);
        assert_eq!(specs[0].name, "src__ok_tool");
        assert_eq!(specs[3].tool, long, "the source is called by its own name");
        let names: std::collections::HashSet<&str> =
            specs.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names.len(), 5, "{names:?}");
        assert!(names.iter().all(|n| function_safe(n)), "{names:?}");
    }

    #[test]
    fn a_large_schema_loses_descriptions_before_parameters() {
        let properties: serde_json::Map<String, serde_json::Value> = (0..40)
            .map(|i| {
                let p = serde_json::json!({ "type": "string", "description": "d".repeat(900) });
                (format!("p{i}"), p)
            })
            .collect();
        let schema = serde_json::json!({ "type": "object", "properties": properties });
        let capped = capped_schema(&schema);
        assert_eq!(capped["properties"].as_object().map(|p| p.len()), Some(40));
        assert!(capped.to_string().chars().count() <= SCHEMA_MAX_CHARS);
    }

    #[test]
    fn snapshot_keeps_only_allowed_tools() {
        let specs = build_specs(
            "src",
            vec![tool("a"), tool("b")],
            &[("b".to_string(), true)],
        );
        assert_eq!(
            specs.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["src__b"]
        );
    }

    #[test]
    fn schemas_are_compacted() {
        let long = "a".repeat(300);
        let schema = serde_json::json!({
            "title": "top",
            "type": "object",
            "properties": {
                "end": {
                    "title": "end",
                    "pattern": "^x$",
                    "description": long,
                    "type": "string"
                },
                "title": {
                    "type": "string"
                }
            }
        });

        let compact = compact_schema(schema, 160);

        assert!(compact.get("title").is_none());
        let end = compact["properties"]["end"].as_object().unwrap();
        assert!(end.get("title").is_none());
        assert!(end.get("pattern").is_none());
        assert_eq!(
            end.get("description")
                .unwrap()
                .as_str()
                .unwrap()
                .chars()
                .count(),
            160
        );
        assert_eq!(
            compact["properties"]["title"]["type"].as_str(),
            Some("string")
        );
    }

    #[test]
    fn descriptions_and_schemas_are_capped() {
        let mut big = tool("a");
        big.description = "d".repeat(DESCRIPTION_MAX_CHARS + 500);
        big.input_schema =
            serde_json::json!({ "type": "object", "x": "s".repeat(SCHEMA_MAX_CHARS) });
        let mut small = tool("b");
        small.input_schema = serde_json::json!({ "type": "object", "properties": {} });
        let allowed = vec![("a".to_string(), true), ("b".to_string(), true)];
        let specs = build_specs("src", vec![big, small.clone()], &allowed);
        assert_eq!(specs[0].description.chars().count(), DESCRIPTION_MAX_CHARS);
        assert_eq!(
            specs[0].input_schema,
            serde_json::json!({ "type": "object" })
        );
        assert_eq!(specs[1].input_schema, small.input_schema);
    }
}

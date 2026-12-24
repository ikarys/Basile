//! Pipeline mode of a run: plan, Limier round, brief, and the `limier_fetch` follow-up.

use basile_agent::offer;
use basile_connectors::mcp::FanOut;
use basile_domain::memory::has_data;
use basile_domain::plan::{self, Plan, PlanEntity, PlanRefusal, Signal, ToolCall, ToolSchema};
use basile_domain::rfc3339_secs;
use basile_forensics::{Fetched, Limits, SILENT, brief, cap};
use basile_store::{map, relations};
use serde_json::{Value, json};
use time::OffsetDateTime;

use super::{Call, Ctx, Outcome, sources_of};
use crate::limier;
use crate::prompt;
use crate::recipe::{Kind, Recipe, Widening};
use crate::toolset::ToolSpec;

/// Source requests of one round, listing and baseline requests included.
const MAX_REQUESTS: u32 = 20;
/// `limier_fetch` calls per run.
const MAX_FOLLOW_UPS: usize = 2;
/// `evidence_search` calls during synthesis: the brief already holds the counted facts, and each
/// call resends the whole conversation.
const MAX_SEARCHES: usize = 3;
/// Plan refusals before the run falls back to the tool loop.
const MAX_REFUSALS: usize = 2;
/// Model text of a refused plan kept in its step, for the retry.
const PLAN_TEXT_MAX_CHARS: usize = 4_000;
/// Tool listings are untrusted and sent on every plan call.
const GENERIC_TOOLS_MAX_CHARS: usize = 12_000;
/// Aliases of related entities tried per (entity, source) at widening step 2.
const RELATED_MAX: usize = 3;
pub(super) const LIMIER_FETCH: &str = "limier_fetch";
const EVIDENCE_SEARCH: &str = "evidence_search";
/// System prompt of the refine call: queries from what the explore calls listed.
const REFINE: &str = "You write the queries of a fetch plan from what listing calls returned. Answer with one JSON object {\"calls\": [...]} only, no prose, no code fence. Each call uses only field, label, stream and metric names that appear in the listings below or in the environment map; never invent one. Same call fields as the plan (source, tool, arguments matching the input schema, subject, signal, time), at most 8 calls, no explore. time holds JSON pointers to the arguments that carry the window start and end, for example {\"start\": \"/start\", \"end\": \"/end\"}, never the timestamps themselves; code writes the window there. Omit time when the tool takes no time range. Give selector: the exact part of the arguments that designates the subject, for example kubernetes.pod_name:immich* or {app=\"immich\"}. Prefer a query that counts or aggregates over one that lists raw lines. Give {\"calls\": []} when no listing shows the subject.";
/// Characters of one explore result shown to the refine call.
const REFINE_RAW_CHARS: usize = 1500;

/// `evidence_search` calls answered so far in this run.
fn searches(steps: &[(String, Value)]) -> usize {
    steps
        .iter()
        .filter(|(kind, payload)| kind == "memory" && payload["name"] == EVIDENCE_SEARCH)
        .count()
}

/// True when the question step marks this turn as a chat turn: the tool loop, no plan, no fetch.
pub(super) fn chat(steps: &[(String, Value)]) -> bool {
    steps
        .iter()
        .find(|(kind, _)| kind == "question")
        .is_some_and(|(_, payload)| payload["chat"].as_bool() == Some(true))
}

/// The run's sources that have an adapter, in `sources_of` order, read from their snapshot tool names.
/// Cloned out of `recipes` so the pipeline can keep borrowing its context mutably.
fn adapted(toolset: &[ToolSpec], recipes: &[Recipe]) -> Vec<(String, Recipe)> {
    sources_of(toolset)
        .into_iter()
        .filter_map(|source| {
            let names: Vec<&str> = toolset
                .iter()
                .filter(|s| s.source == source)
                .map(|s| s.tool.as_str())
                .collect();
            limier::recipe_for(recipes, &names).map(|recipe| (source, recipe.clone()))
        })
        .collect()
}

/// The values a source's calls repeat over: one `None` without a fan-out.
fn scopes(fan_out: Option<&FanOut>) -> Vec<Option<(String, String)>> {
    match fan_out {
        None => vec![None],
        Some(fan_out) => fan_out
            .values
            .iter()
            .map(|value| Some((fan_out.argument.clone(), value.clone())))
            .collect(),
    }
}

fn scoped(subject: &str, scope: &Option<(String, String)>) -> String {
    match scope {
        None => subject.to_string(),
        Some((argument, value)) => format!("{subject} [{argument}={value}]"),
    }
}

/// Signals whose metric queries start from the entity's name go first: the others guess
/// conventional names (kube_*, container_*) and must not use up the request cap before them.
/// In a sweep, `Activity` is the firing alerts, the strongest lead, so it goes first there too.
fn metrics_order(signals: &[Signal]) -> Vec<Signal> {
    let mut ordered = signals.to_vec();
    ordered.sort_by_key(|s| match s {
        Signal::Activity => 0,
        Signal::Errors => 1,
        _ => 2,
    });
    ordered
}

/// Read tools of sources that have no adapter, in toolset order.
fn generic<'a>(toolset: &'a [ToolSpec], recipes: &[Recipe]) -> Vec<&'a ToolSpec> {
    let adapted_sources: Vec<String> = adapted(toolset, recipes)
        .into_iter()
        .map(|(source, _)| source)
        .collect();
    toolset
        .iter()
        .filter(|s| !s.source.is_empty() && s.read && !adapted_sources.contains(&s.source))
        .collect()
}

/// Every read tool of the turn's sources, adapted ones included: a follow-up may read a source
/// directly for data the brief names but no recipe signal fetches, such as one metric.
fn read_tools(toolset: &[ToolSpec]) -> Vec<&ToolSpec> {
    toolset
        .iter()
        .filter(|s| !s.source.is_empty() && s.read)
        .collect()
}

/// The input schemas of the generic read tools, for `plan::check`.
fn schemas<'a>(specs: &[&'a ToolSpec]) -> Vec<ToolSchema<'a>> {
    specs
        .iter()
        .map(|s| ToolSchema {
            source: &s.source,
            tool: &s.tool,
            schema: &s.input_schema,
        })
        .collect()
}

/// Sources the plan may name: adapted sources first, then generic sources, deduplicated.
fn allowed_sources(toolset: &[ToolSpec], recipes: &[Recipe]) -> Vec<String> {
    let mut sources: Vec<String> = adapted(toolset, recipes)
        .into_iter()
        .map(|(source, _)| source)
        .collect();
    for spec in generic(toolset, recipes) {
        if !sources.contains(&spec.source) {
            sources.push(spec.source.clone());
        }
    }
    sources
}

/// The generic tool listing for the plan prompt, capped as a whole; sources interleaved so the cap
/// cuts every source alike. It uses compact lines so every tool keeps its argument names before
/// any is dropped.
fn generic_tools_section(specs: &[&ToolSpec]) -> String {
    let header =
        "Sources without an adapter: write `calls` for them, using only these read tools.\n";
    // Room for the closing "(N more tools not listed)" line.
    let budget = GENERIC_TOOLS_MAX_CHARS.saturating_sub(40);
    let ordered = round_robin(specs);
    let detailed_chars = header.chars().count()
        + ordered
            .iter()
            .map(|spec| tool_line(spec, 160, 40).chars().count())
            .sum::<usize>();
    let (description_chars, hint_chars) = if detailed_chars > budget {
        (60, 0)
    } else {
        (160, 40)
    };
    let mut section = String::from(header);
    for (index, spec) in ordered.iter().enumerate() {
        let line = tool_line(spec, description_chars, hint_chars);
        if section.chars().count() + line.chars().count() > budget {
            section.push_str(&format!(
                "({} more tools not listed)\n",
                ordered.len() - index
            ));
            break;
        }
        section.push_str(&line);
    }
    section
}

/// One listing line for a tool, with the description and argument hints capped.
fn tool_line(spec: &ToolSpec, description_chars: usize, hint_chars: usize) -> String {
    format!(
        "- {}/{}: {} Args: {}\n",
        spec.source,
        spec.tool,
        one_line(&spec.description, description_chars),
        tool_args(&spec.input_schema, hint_chars)
    )
}

/// `text` on one line, capped: the listing is line-based.
fn one_line(text: &str, max_chars: usize) -> String {
    cap(
        &text.split_whitespace().collect::<Vec<_>>().join(" "),
        max_chars,
    )
    .0
}

const REQUIREMENT_HINT_CHARS: usize = 60;

/// The sentence stating a conditional requirement, which the JSON schema cannot express.
fn requirement(description: &str) -> Option<&str> {
    description
        .split(". ")
        .find(|sentence| sentence.to_lowercase().contains("required"))
}

/// Top-level arguments as `name*:type (hint)`, `*` marking required ones; a requirement sentence
/// is the hint whatever `hint_chars` is; `plan::check` still validates calls against the full schema.
fn tool_args(schema: &Value, hint_chars: usize) -> String {
    let required = schema["required"].as_array();
    let args: Vec<String> = schema["properties"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, prop)| {
            let star = if required.is_some_and(|r| r.iter().any(|v| v == name.as_str())) {
                "*"
            } else {
                ""
            };
            let kind = match prop["enum"].as_array() {
                Some(values) => values
                    .iter()
                    .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string))
                    .collect::<Vec<_>>()
                    .join("|"),
                None => prop["type"].as_str().unwrap_or("any").to_string(),
            };
            let description = prop["description"].as_str().unwrap_or("");
            let hint = if let Some(sentence) = requirement(description) {
                one_line(sentence, REQUIREMENT_HINT_CHARS)
            } else if hint_chars == 0 {
                String::new()
            } else {
                one_line(description, hint_chars)
            };
            if hint.is_empty() {
                format!("{name}{star}:{kind}")
            } else {
                format!("{name}{star}:{kind} ({hint})")
            }
        })
        .collect();
    if args.is_empty() {
        "none".to_string()
    } else {
        args.join("; ")
    }
}

/// Tools interleaved by source, keeping each source's tool order and the sources' first-seen order.
fn round_robin<'a>(specs: &[&'a ToolSpec]) -> Vec<&'a ToolSpec> {
    let mut groups: Vec<Vec<&'a ToolSpec>> = Vec::new();
    for spec in specs {
        match groups.iter_mut().find(|g| g[0].source == spec.source) {
            Some(group) => group.push(spec),
            None => groups.push(vec![spec]),
        }
    }
    let depth = groups.iter().map(Vec::len).max().unwrap_or(0);
    (0..depth)
        .flat_map(|i| groups.iter().filter_map(move |g| g.get(i).copied()))
        .collect()
}

/// The `limier_fetch` tool definition: the plan schema, `window` and `sources` optional.
fn fetch_tool() -> ToolSpec {
    ToolSpec {
        name: LIMIER_FETCH.to_string(),
        source: String::new(),
        tool: LIMIER_FETCH.to_string(),
        description: "Fetch more data: code queries the sources for these entities and signals and returns a new brief. window and sources default to the plan's. calls may also read any source of this turn directly with its read tools, for data the brief names but no signal fetches, such as one metric: each call is {source, tool, arguments}, and code writes the window into the tool's start and end arguments. At most 2 calls per run."
            .to_string(),
        input_schema: plan::schema(),
        read: false,
    }
}

/// The arguments of a `limier_fetch` call with the plan's window and sources filled in when absent.
fn with_defaults(mut args: Value, plan: &Plan) -> Value {
    if !args.is_object() {
        return args;
    }
    if args["window"].is_null() {
        args["window"] = serde_json::to_value(plan.window).unwrap_or(Value::Null);
    }
    if args["sources"].is_null() {
        args["sources"] = serde_json::to_value(&plan.sources).unwrap_or(Value::Null);
    }
    args
}

struct Round {
    requests: u32,
    fetched: Vec<Hit>,
    not_run: Vec<String>,
    failed: Vec<String>,
    unknown: Vec<String>,
    used_selectors: Vec<String>,
    scope: Option<(String, String)>,
}

impl Round {
    /// Keeps the first block for an answer already fetched from the same source; empty answers
    /// are all kept since each one says which query found nothing.
    fn push(&mut self, hit: Hit) {
        if has_data(&hit.raw)
            && self
                .fetched
                .iter()
                .any(|h| h.source == hit.source && h.raw == hit.raw)
        {
            return;
        }
        self.fetched.push(hit);
    }
}

struct Hit {
    source: String,
    subject: String,
    signal: Signal,
    evidence: i64,
    raw: String,
    baseline: Option<(i64, String)>,
    /// A silent-series result: rendered as such, whatever its signal.
    silent: bool,
}

impl Ctx<'_> {
    /// Before the loop: a chat turn stays on the tool loop; otherwise enter pipeline mode, plan and
    /// run the first round when the run is new, or read the mode back from the log on resume.
    /// `Some` ends the run with that outcome.
    pub(super) async fn prepare(&mut self) -> anyhow::Result<Option<anyhow::Result<()>>> {
        let mut steps = self.steps().await?;
        if steps.iter().any(|(kind, _)| kind == "fallback") {
            return Ok(None);
        }
        if chat(&steps) {
            if self.pipeline.is_some() {
                self.system = format!("{}\n\n{}", self.system, prompt::CHAT);
            }
            return Ok(None);
        }
        if let Some((_, payload)) = steps
            .iter()
            .rev()
            .find(|(kind, payload)| kind == "plan" && payload["plan"].is_object())
        {
            let plan: Plan = serde_json::from_value(payload["plan"].clone())?;
            self.enter(plan.clone());
            let has_brief = steps
                .iter()
                .any(|(kind, payload)| kind == "brief" && payload["call_id"].is_null());
            if !has_brief {
                self.round(&plan, None).await?;
            }
            return Ok(None);
        }
        let allowed = allowed_sources(&self.toolset, &self.recipes);
        if steps.iter().any(|(kind, _)| kind == "assistant") {
            return Ok(None);
        }
        if self.pipeline.is_none() || self.p.llm.is_none() || allowed.is_empty() {
            return Ok(None);
        }

        loop {
            let refusals = steps
                .iter()
                .filter(|(kind, payload)| kind == "plan" && payload["refused"].is_string())
                .count();
            if refusals >= MAX_REFUSALS {
                self.step("fallback", json!({ "reason": "plan refused twice" }))
                    .await?;
                return Ok(None);
            }

            let Some(llm) = self.p.llm.clone() else {
                return Ok(None);
            };
            let completion = match self.plan_call(&steps, &llm).await {
                Ok(completion) => completion,
                Err(error) => {
                    self.log_model_error(&error);
                    return Ok(Some(self.fail("model_error").await));
                }
            };
            self.record(&completion, llm.model()).await?;
            let text = completion.content;
            let checked = {
                let generic_specs = generic(&self.toolset, &self.recipes);
                let tool_schemas = schemas(&generic_specs);
                match basile_connectors::llm::extract_json(&text) {
                    Some(value) => plan::check(
                        &value.to_string(),
                        OffsetDateTime::now_utc(),
                        &allowed,
                        &tool_schemas,
                    ),
                    None => Err(PlanRefusal::NotAnObject.into()),
                }
            };
            match checked {
                Err(refusal) => {
                    self.plan_refused_step(&text, refusal).await?;
                    steps = self.steps().await?;
                }
                Ok(plan) => {
                    self.step("plan", json!({ "plan": plan, "refused": null }))
                        .await?;
                    self.enter(plan.clone());
                    self.round(&plan, None).await?;
                    return Ok(None);
                }
            }
        }
    }

    async fn plan_call(
        &self,
        steps: &[(String, Value)],
        llm: &basile_connectors::llm::Llm,
    ) -> anyhow::Result<basile_connectors::llm::Completion> {
        let Some(pipeline) = self.pipeline else {
            anyhow::bail!("no pipeline prompts");
        };
        let system = format!(
            "{}\n\nJSON Schema of the plan:\n{}",
            pipeline.plan,
            plan::schema()
        );
        let question = steps
            .iter()
            .find(|(kind, _)| kind == "question")
            .map(|(_, payload)| prompt::question_text(payload))
            .unwrap_or_default();
        let adapted = adapted(&self.toolset, &self.recipes);
        let sources = adapted
            .iter()
            .map(|(source, recipe)| match recipe.kind {
                Kind::Metrics => format!("{source} (metrics)"),
                Kind::Logs => format!("{source} (logs)"),
            })
            .collect::<Vec<_>>()
            .join(", ");
        let generic_specs = generic(&self.toolset, &self.recipes);
        let mut content = question;
        if !sources.is_empty() {
            content.push_str(&format!("\n\nSources with an adapter: {sources}."));
        }
        if !generic_specs.is_empty() {
            content.push_str(&format!("\n\n{}", generic_tools_section(&generic_specs)));
        }
        let mut messages = self.plan_history.clone();
        messages.push(json!({
            "role": "user",
            "content": content,
        }));
        for (_, payload) in steps.iter().filter(|(kind, _)| kind == "plan") {
            if let Some(refused) = payload["refused"].as_str() {
                let text = payload["text"].as_str().unwrap_or_default();
                messages.push(json!({ "role": "assistant", "content": text }));
                messages.push(json!({
                    "role": "user",
                    "content": format!("Plan refused: {refused} Answer with the corrected JSON object only."),
                }));
            }
        }
        llm.chat(&system, messages, json!([]), llm.plan_effort())
            .await
    }

    async fn plan_refused_step(
        &mut self,
        text: &str,
        refusal: plan::Refused,
    ) -> anyhow::Result<()> {
        self.step(
            "plan",
            json!({
                "plan": null,
                "refused": refusal.message(),
                "text": cap(text, PLAN_TEXT_MAX_CHARS).0,
            }),
        )
        .await
    }

    /// Pipeline mode from now on: no catalog, the kit's internal tools and `limier_fetch`.
    fn enter(&mut self, plan: Plan) {
        // The shared prompt comes first so the cached prefix is the tool loop's.
        self.system = match self.pipeline {
            Some(pipeline) => format!("{}\n\n{}", self.system_prompt, pipeline.synthesis),
            None => self.system_prompt.to_string(),
        };
        let mut tools = self
            .toolset
            .iter()
            .filter(|s| s.source.is_empty())
            .cloned()
            .collect::<Vec<_>>();
        tools.push(fetch_tool());
        self.tools = offer::tools_json(&tools);
        self.plan = Some(plan);
    }

    /// A tool call in pipeline mode: `limier_fetch`, or an internal tool through the normal path.
    pub(super) async fn pipeline_call(&mut self, call: Call) -> anyhow::Result<()> {
        if call.name == LIMIER_FETCH {
            return self.limier_fetch(call).await;
        }
        if call.name == EVIDENCE_SEARCH {
            let steps = self.steps().await?;
            if searches(&steps) >= MAX_SEARCHES {
                return self
                    .step(
                        "rejected",
                        json!({
                            "call_id": call.id,
                            "name": call.name,
                            "reason": "search budget reached: answer from the brief and the results you have",
                        }),
                    )
                    .await;
            }
        }
        if self
            .toolset
            .iter()
            .any(|s| s.name == call.name && s.source.is_empty())
        {
            return self.handle_resolved(call).await;
        }
        self.step(
            "rejected",
            json!({ "call_id": call.id, "name": call.name, "reason": "tool not available" }),
        )
        .await
    }

    async fn limier_fetch(&mut self, call: Call) -> anyhow::Result<()> {
        let steps = self.steps().await?;
        let follow_ups = steps
            .iter()
            .filter(|(kind, payload)| kind == "brief" && payload["call_id"].is_string())
            .count();
        if follow_ups >= MAX_FOLLOW_UPS {
            return self
                .step(
                    "rejected",
                    json!({
                        "call_id": call.id,
                        "name": call.name,
                        "reason": "follow-up budget reached",
                    }),
                )
                .await;
        }
        let args = if call.arguments.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str::<Value>(&call.arguments).unwrap_or(Value::Null)
        };
        let Some(args) = args.as_object().cloned() else {
            return self
                .step(
                    "tool_error",
                    json!({
                        "call_id": call.id,
                        "name": call.name,
                        "message": "invalid arguments",
                    }),
                )
                .await;
        };
        let Some(plan) = self.plan.clone() else {
            anyhow::bail!("pipeline mode without a plan");
        };
        let args = with_defaults(Value::Object(args), &plan);
        let allowed = allowed_sources(&self.toolset, &self.recipes);
        let checked = {
            let specs = read_tools(&self.toolset);
            let tool_schemas = schemas(&specs);
            plan::check(
                &args.to_string(),
                OffsetDateTime::now_utc(),
                &allowed,
                &tool_schemas,
            )
            .map_err(|refused| refused.message())
        };
        let checked = match checked {
            Ok(checked) => checked,
            Err(message) => {
                return self
                    .step(
                        "tool_error",
                        json!({
                            "call_id": call.id,
                            "name": call.name,
                            "message": message,
                        }),
                    )
                    .await;
            }
        };
        self.round(&checked, Some(&call)).await
    }

    /// One Limier round: fetch steps for every request, then the brief step. `call` is the
    /// `limier_fetch` call it answers, if any.
    async fn round(&mut self, plan: &Plan, call: Option<&Call>) -> anyhow::Result<()> {
        let mut round = Round {
            requests: 0,
            fetched: Vec::new(),
            not_run: Vec::new(),
            failed: Vec::new(),
            unknown: plan.unknown.clone(),
            used_selectors: Vec::new(),
            scope: None,
        };
        let mut conn = self.conn().await?;
        let aliases = map::usable(&mut conn, &self.run_sources()).await?;
        let relations = relations::usable(&mut conn).await?;
        drop(conn);

        for entity in &plan.entities {
            for (source, recipe) in adapted(&self.toolset, &self.recipes) {
                if !plan.sources.iter().any(|s| s == &source) {
                    continue;
                }
                let fan_out = self
                    .p
                    .mcp
                    .snapshot()
                    .iter()
                    .find(|s| s.id == source)
                    .and_then(|s| s.fan_out().cloned());
                for scope in scopes(fan_out.as_ref()) {
                    round.scope = scope;
                    match recipe.kind {
                        Kind::Metrics => {
                            let alias = aliases
                                .iter()
                                .find(|a| a.entity == entity.name && a.source == source)
                                .map(|a| a.selector.as_str());
                            let subject = scoped(&entity.name, &round.scope);
                            for signal in &metrics_order(&plan.signals) {
                                let widening = if signal == &Signal::Activity && alias.is_none() {
                                    5
                                } else {
                                    1
                                };
                                for req in limier::metrics_requests(
                                    &recipe,
                                    &entity.name,
                                    alias,
                                    *signal,
                                    &plan.window,
                                ) {
                                    self.window_request(
                                        &mut round,
                                        &source,
                                        &subject,
                                        &req,
                                        widening,
                                        true,
                                        &plan.window,
                                    )
                                    .await?;
                                }
                                // Next to the activity it completes, before the signals that
                                // guess metric names can use up the request cap.
                                let silent = limier::silent_requests(
                                    &recipe,
                                    signal,
                                    &entity.name,
                                    alias,
                                    &plan.window,
                                );
                                self.silent(&mut round, &source, &subject, &silent).await?;
                            }
                        }
                        Kind::Logs => {
                            let subject = scoped(&entity.name, &round.scope);
                            let found = self
                                .find_selector(
                                    &mut round,
                                    &source,
                                    &recipe,
                                    entity,
                                    &aliases,
                                    &relations,
                                    &plan.window,
                                )
                                .await?;
                            let Some((selector, level)) = found else {
                                round
                                    .unknown
                                    .push(format!("{subject}: no logs stream found on {source}"));
                                continue;
                            };
                            for signal in &plan.signals {
                                let requests = if signal == &Signal::Activity {
                                    limier::patterns_requests(&recipe, &selector, &plan.window)
                                } else {
                                    limier::logs_requests(&recipe, &selector, *signal, &plan.window)
                                };
                                for req in requests {
                                    self.window_request(
                                        &mut round,
                                        &source,
                                        &subject,
                                        &req,
                                        level,
                                        false,
                                        &plan.window,
                                    )
                                    .await?;
                                }
                            }
                        }
                    }
                }
                round.scope = None;
            }
        }

        if plan.entities.is_empty() {
            self.sweep(&mut round, plan).await?;
        }

        self.generic_requests(&mut round, plan).await?;

        let unverified: Vec<String> = self
            .unverified
            .iter()
            .filter(|selector| {
                round
                    .used_selectors
                    .iter()
                    .any(|used| used.contains(selector.as_str()))
            })
            .cloned()
            .collect();
        let plan_sentence = {
            let entities = plan
                .entities
                .iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let signals = plan
                .signals
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let sources = plan.sources.join(", ");
            let mut sentence = format!(
                "{entities} over {} to {}, signals {}, sources {}",
                rfc3339_secs(plan.window.start),
                rfc3339_secs(plan.window.end),
                signals,
                sources
            );
            if !plan.calls.is_empty() {
                sentence.push_str(&format!(", {} generic call(s)", plan.calls.len()));
            }
            sentence
        };
        let fetched_refs: Vec<Fetched<'_>> = round
            .fetched
            .iter()
            .map(|hit| Fetched {
                source: hit.source.as_str(),
                subject: hit.subject.as_str(),
                signal: if hit.silent {
                    SILENT
                } else {
                    hit.signal.as_str()
                },
                evidence: hit.evidence,
                raw: hit.raw.as_str(),
                baseline: hit.baseline.as_ref().map(|(id, raw)| (*id, raw.as_str())),
            })
            .collect();
        let text = brief(
            &plan_sentence,
            &fetched_refs,
            &Limits {
                unknown: &round.unknown,
                not_run: &round.not_run,
                failed: &round.failed,
                unverified: &unverified,
            },
        );
        let evidence_ids: Vec<i64> = round
            .fetched
            .iter()
            .flat_map(|hit| {
                [Some(hit.evidence), hit.baseline.as_ref().map(|(id, _)| *id)]
                    .into_iter()
                    .flatten()
            })
            .collect();
        let mut limits = round.unknown;
        limits.extend(round.not_run);
        limits.extend(round.failed);
        limits.extend(unverified);
        let mut payload = json!({
            "text": text,
            "evidence_ids": evidence_ids,
            "limits": limits,
        });
        if let Some(call) = call {
            payload["call_id"] = json!(call.id);
            payload["name"] = json!(call.name);
        }
        self.used.rounds += 1;
        self.step("brief", payload).await
    }

    /// Sweep every series and log stream when the plan names no system.
    async fn sweep(&mut self, round: &mut Round, plan: &Plan) -> anyhow::Result<()> {
        for (source, recipe) in adapted(&self.toolset, &self.recipes) {
            if !plan.sources.iter().any(|s| s == &source) {
                continue;
            }
            let always = recipe.kind == Kind::Metrics;
            for signal in &metrics_order(&plan.signals) {
                for req in limier::sweep_requests(&recipe, *signal, &plan.window) {
                    self.window_request(round, &source, "all", &req, 1, always, &plan.window)
                        .await?;
                }
            }
        }
        Ok(())
    }

    /// `always`: take the baseline even when the window is empty, as for metrics, where an
    /// empty window next to a busy baseline is the finding.
    #[allow(clippy::too_many_arguments)] // one request's worth of independent inputs
    async fn window_request(
        &mut self,
        round: &mut Round,
        source: &str,
        subject: &str,
        req: &limier::Request,
        widening: u8,
        always: bool,
        window: &basile_domain::plan::Window,
    ) -> anyhow::Result<()> {
        let Some(stored) = self.request(round, source, req, widening).await? else {
            return Ok(());
        };
        let (evidence, raw) = stored;
        let baseline = if always || has_data(&raw) {
            let baseline_req = limier::baseline(req, window);
            self.request(round, source, &baseline_req, widening).await?
        } else {
            None
        };
        round.push(Hit {
            source: source.to_string(),
            subject: subject.to_string(),
            signal: req.signal,
            evidence,
            raw,
            baseline,
            silent: false,
        });
        Ok(())
    }

    /// Run the plan's calls for sources without an adapter.
    async fn generic_requests(&mut self, round: &mut Round, plan: &Plan) -> anyhow::Result<()> {
        let mut explored = Vec::new();
        for call in plan.calls.iter().filter(|call| call.explore) {
            if plan.sources.iter().any(|s| s == &call.source) {
                explored.extend(
                    self.planned_call(round, call, &plan.window, &plan.entities)
                        .await?,
                );
            }
        }

        let mut refined = Vec::new();
        if !explored.is_empty() {
            refined = self.refine(round, plan, &explored).await?;
            for call in &refined {
                if plan.sources.iter().any(|s| s == &call.source) {
                    self.planned_call(round, call, &plan.window, &plan.entities)
                        .await?;
                }
            }
        }

        for call in plan.calls.iter().filter(|call| !call.explore) {
            if plan.sources.iter().any(|s| s == &call.source) {
                self.planned_call(round, call, &plan.window, &plan.entities)
                    .await?;
            }
        }

        let mut call_sources: Vec<String> =
            plan.calls.iter().map(|call| call.source.clone()).collect();
        call_sources.extend(refined.iter().map(|call| call.source.clone()));
        let adapted_sources = adapted(&self.toolset, &self.recipes);
        for source in &plan.sources {
            let has_adapter = adapted_sources.iter().any(|(s, _)| s == source);
            if !has_adapter && !call_sources.iter().any(|s| s == source) {
                round.unknown.push(format!("{source}: no calls planned"));
            }
        }
        Ok(())
    }

    /// One planned call, once per fan-out scope when its arguments name none; returns the calls
    /// that answered with their raw, for the refine call.
    async fn planned_call(
        &mut self,
        round: &mut Round,
        call: &ToolCall,
        window: &basile_domain::plan::Window,
        entities: &[PlanEntity],
    ) -> anyhow::Result<Vec<(ToolCall, String)>> {
        let fan_out = self
            .p
            .mcp
            .snapshot()
            .iter()
            .find(|s| s.id == call.source)
            .and_then(|s| s.fan_out().cloned());
        let has_argument = fan_out
            .as_ref()
            .map(|fan_out| call.arguments.get(fan_out.argument.as_str()).is_some())
            .unwrap_or(true);
        let mut raws = Vec::new();
        if has_argument {
            if let Some((_, raw)) = self.call_request(round, call, window, entities).await? {
                raws.push((call.clone(), raw));
            }
        } else {
            for scope in scopes(fan_out.as_ref()) {
                round.scope = scope;
                let mut scoped_call = call.clone();
                scoped_call.subject = scoped(&call.subject, &round.scope);
                if let Some((_, raw)) = self
                    .call_request(round, &scoped_call, window, entities)
                    .await?
                {
                    raws.push((scoped_call, raw));
                }
            }
        }
        round.scope = None;
        Ok(raws)
    }

    async fn call_request(
        &mut self,
        round: &mut Round,
        call: &ToolCall,
        window: &basile_domain::plan::Window,
        entities: &[PlanEntity],
    ) -> anyhow::Result<Option<(i64, String)>> {
        let req = limier::Request {
            tool: call.tool.clone(),
            arguments: call.arguments.clone(),
            signal: call.signal,
            time: call.time.clone(),
        };
        let Some(stored) = self.request(round, &call.source, &req, 1).await? else {
            return Ok(None);
        };
        let (evidence, raw) = stored;
        let with_data = has_data(&raw);
        let baseline = if !call.explore && req.time.is_some() && with_data {
            let baseline_req = limier::baseline(&req, window);
            self.request(round, &call.source, &baseline_req, 1).await?
        } else {
            None
        };
        round.push(Hit {
            source: call.source.clone(),
            subject: call.subject.clone(),
            signal: call.signal,
            evidence,
            raw: raw.clone(),
            baseline,
            silent: false,
        });
        // A direct read on an adapted source is a one-off: as an alias it would replace the recipe's activity query.
        if !call.explore
            && with_data
            && !adapted(&self.toolset, &self.recipes)
                .iter()
                .any(|(source, _)| source == &call.source)
            && let Some(selector) = &call.selector
            && let Some(entity) = entities.iter().find(|entity| entity.name == call.subject)
        {
            self.learn(entity, &call.source, selector, evidence).await;
        }
        Ok(Some((evidence, raw)))
    }

    /// Ask the plan model for queries written from the explore results. A refused or failed
    /// refine leaves a `refine:` line under `Limits` and returns no call.
    async fn refine(
        &mut self,
        round: &mut Round,
        plan: &Plan,
        explored: &[(ToolCall, String)],
    ) -> anyhow::Result<Vec<ToolCall>> {
        let Some(llm) = self.p.llm.clone() else {
            return Ok(Vec::new());
        };
        let system = format!(
            "{REFINE}\n\nJSON Schema of one call:\n{}",
            plan::schema()["properties"]["calls"]["items"]
        );
        let steps = self.steps().await?;
        let question = steps
            .iter()
            .find(|(kind, _)| kind == "question")
            .map(|(_, payload)| prompt::question_text(payload))
            .unwrap_or_default();
        let generic_specs = generic(&self.toolset, &self.recipes);
        let mut content = question;
        content.push_str(&format!(
            "\n\nPlan: entities {}, signals {}, window {} to {}.",
            plan.entities
                .iter()
                .map(|entity| entity.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            plan.signals
                .iter()
                .map(|signal| signal.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            rfc3339_secs(plan.window.start),
            rfc3339_secs(plan.window.end)
        ));
        content.push_str(&format!("\n\n{}", generic_tools_section(&generic_specs)));
        content.push_str("\n\nListings:");
        for (call, raw) in explored {
            let raw = if raw.chars().count() > REFINE_RAW_CHARS {
                format!(
                    "{} [cut]",
                    raw.chars().take(REFINE_RAW_CHARS).collect::<String>()
                )
            } else {
                raw.clone()
            };
            content.push_str(&format!(
                "\n- {}/{} {}: {}",
                call.source, call.tool, call.arguments, raw
            ));
        }
        let completion = match llm
            .chat(
                &system,
                vec![json!({ "role": "user", "content": content })],
                json!([]),
                llm.plan_effort(),
            )
            .await
        {
            Ok(completion) => completion,
            Err(error) => {
                self.log_model_error(&error);
                round.failed.push("refine: model error".into());
                return Ok(Vec::new());
            }
        };
        let checked = match basile_connectors::llm::extract_json(&completion.content) {
            Some(value) => plan::check_refined(&value.to_string(), plan, &schemas(&generic_specs)),
            None => Err(PlanRefusal::NotAnObject.into()),
        };
        self.record(&completion, llm.model()).await?;
        let refusal = match checked {
            Ok(calls) => {
                let mut refined_plan = plan.clone();
                refined_plan.calls = plan
                    .calls
                    .iter()
                    .filter(|call| !call.explore)
                    .cloned()
                    .chain(calls.iter().cloned())
                    .collect();
                self.step(
                    "plan",
                    json!({
                        "plan": refined_plan.clone(),
                        "refused": null,
                        "refined": true
                    }),
                )
                .await?;
                if self.plan.is_some() {
                    self.plan = Some(refined_plan);
                }
                return Ok(calls);
            }
            Err(refusal) => refusal,
        };
        round.failed.push(format!("refine: {}", refusal.message()));
        Ok(Vec::new())
    }

    #[allow(clippy::too_many_arguments)] // one lookup's worth of independent inputs
    async fn find_selector(
        &mut self,
        round: &mut Round,
        source: &str,
        recipe: &Recipe,
        entity: &PlanEntity,
        aliases: &[map::Alias],
        relations: &[relations::Relation],
        window: &basile_domain::plan::Window,
    ) -> anyhow::Result<Option<(String, u8)>> {
        let own = aliases
            .iter()
            .filter(|a| a.entity == entity.name && a.source == source)
            .map(|a| a.selector.as_str())
            .collect::<Vec<_>>();
        for (index, selector) in own.iter().enumerate() {
            let level = if index == 0 { 1 } else { 2 };
            if let Some(found) = self
                .probe(round, source, recipe, entity, selector, level, window)
                .await?
            {
                return Ok(Some(found));
            }
        }

        let related = relations
            .iter()
            .filter(|r| r.from_name == entity.name || r.to_name == entity.name)
            .flat_map(|r| [r.from_name.as_str(), r.to_name.as_str()])
            .filter(|name| *name != entity.name)
            .collect::<Vec<_>>();
        let mut related_selectors: Vec<&str> = Vec::new();
        for name in related {
            for alias in aliases
                .iter()
                .filter(|a| a.entity == name && a.source == source)
                .map(|a| a.selector.as_str())
            {
                if !related_selectors.contains(&alias) {
                    related_selectors.push(alias);
                }
            }
            if related_selectors.len() >= RELATED_MAX {
                break;
            }
        }
        for selector in related_selectors {
            if let Some(found) = self
                .probe(round, source, recipe, entity, selector, 2, window)
                .await?
            {
                return Ok(Some(found));
            }
        }

        // A recipe without widening stops at the selectors the map already holds.
        let Some(widening) = &recipe.widening else {
            return Ok(None);
        };
        let fields = self.listing_fields(round, source, widening, window).await?;
        for field in fields {
            let values = self
                .listing_values(
                    round,
                    source,
                    recipe,
                    widening,
                    &field,
                    &entity.name,
                    window,
                )
                .await?;
            for candidate in values {
                if let Some(found) = self
                    .probe(round, source, recipe, entity, &candidate, 3, window)
                    .await?
                {
                    return Ok(Some(found));
                }
            }
        }
        // Kubernetes metadata is often a plain field, not a stream field.
        let req = limier::plain_field_names_request(widening, window);
        if let Some((_, raw)) = self.request(round, source, &req, 3).await?
            && let Some(selector) = limier::plain_selector(
                recipe,
                widening,
                &limier::pick_plain_fields(widening, &raw),
                &entity.name,
            )
            && let Some(found) = self
                .probe(round, source, recipe, entity, &selector, 3, window)
                .await?
        {
            return Ok(Some(found));
        }
        match limier::full_text_selector(recipe, widening, &entity.name) {
            Some(selector) => {
                self.probe(round, source, recipe, entity, &selector, 4, window)
                    .await
            }
            None => Ok(None),
        }
    }

    #[allow(clippy::too_many_arguments)] // one probe's worth of independent inputs
    async fn probe(
        &mut self,
        round: &mut Round,
        source: &str,
        recipe: &Recipe,
        entity: &PlanEntity,
        selector: &str,
        level: u8,
        window: &basile_domain::plan::Window,
    ) -> anyhow::Result<Option<(String, u8)>> {
        let req = limier::logs_requests(recipe, selector, Signal::Activity, window)
            .into_iter()
            .next();
        let Some(req) = req else {
            return Ok(None);
        };
        let Some(stored) = self.request(round, source, &req, level).await? else {
            return Ok(None);
        };
        let (evidence, raw) = stored;
        if !has_data(&raw) {
            return Ok(None);
        }
        // Steps 1 and 2 used selectors the map already holds; full text (4) is too loose to learn.
        if level == 3 {
            self.learn(entity, source, selector, evidence).await;
        }
        let baseline = self
            .request(round, source, &limier::baseline(&req, window), level)
            .await?;
        round.push(Hit {
            source: source.to_string(),
            subject: entity.name.clone(),
            signal: Signal::Activity,
            evidence,
            raw,
            baseline,
            silent: false,
        });
        Ok(Some((selector.to_string(), level)))
    }

    async fn listing_fields(
        &mut self,
        round: &mut Round,
        source: &str,
        widening: &Widening,
        window: &basile_domain::plan::Window,
    ) -> anyhow::Result<Vec<String>> {
        let req = limier::field_names_request(widening, window);
        let Some(stored) = self.request(round, source, &req, 3).await? else {
            return Ok(Vec::new());
        };
        let (_, raw) = stored;
        Ok(limier::pick_fields(widening, &raw))
    }

    #[allow(clippy::too_many_arguments)] // one listing's worth of independent inputs
    async fn listing_values(
        &mut self,
        round: &mut Round,
        source: &str,
        recipe: &Recipe,
        widening: &Widening,
        field: &str,
        name: &str,
        window: &basile_domain::plan::Window,
    ) -> anyhow::Result<Vec<String>> {
        let req = limier::field_values_request(widening, field, window);
        let Some(stored) = self.request(round, source, &req, 3).await? else {
            return Ok(Vec::new());
        };
        let (_, raw) = stored;
        Ok(limier::candidates(recipe, widening, &raw, field, name))
    }

    /// Asks for the series of `subject` that stopped before the window and keeps the answers
    /// apart from its activity: the brief renders them as last samples.
    async fn silent(
        &mut self,
        round: &mut Round,
        source: &str,
        subject: &str,
        requests: &[limier::Request],
    ) -> anyhow::Result<()> {
        let mut seen = std::collections::BTreeSet::new();
        for (n, req) in requests.iter().enumerate() {
            let Some((evidence, raw)) = self.request(round, source, req, 1).await? else {
                continue;
            };
            // The alias answer is often a part of the name answer: a block that names no new
            // stopped series would only repeat it, with a narrower count of what still reports.
            let series = basile_forensics::silent_series(&raw);
            if n > 0 && series.is_subset(&seen) {
                continue;
            }
            seen.extend(series);
            round.push(Hit {
                source: source.to_string(),
                subject: subject.to_string(),
                signal: Signal::Activity,
                evidence,
                raw,
                baseline: None,
                silent: true,
            });
        }
        Ok(())
    }

    /// One request through the gateway, written as a `fetch` step. `None` when it was not run,
    /// was refused or failed; the reason goes to the round's limits.
    async fn request(
        &mut self,
        round: &mut Round,
        source: &str,
        req: &limier::Request,
        widening: u8,
    ) -> anyhow::Result<Option<(i64, String)>> {
        let Some(spec) = self
            .toolset
            .iter()
            .find(|s| s.source == source && s.tool == req.tool)
            .cloned()
        else {
            round
                .failed
                .push(format!("{source}/{}: tool not in this turn", req.tool));
            return Ok(None);
        };
        let scoped_req;
        let req = if let Some((argument, value)) = &round.scope {
            let properties = &spec.input_schema["properties"];
            if properties.is_object()
                && properties.get(argument.as_str()).is_some()
                && req.arguments.is_object()
                && req.arguments.get(argument.as_str()).is_none()
            {
                let mut arguments = req.arguments.clone();
                arguments[argument.as_str()] = Value::String(value.clone());
                scoped_req = limier::Request {
                    arguments,
                    ..req.clone()
                };
                &scoped_req
            } else {
                req
            }
        } else {
            req
        };
        // The cap is checked before the cache, so a request past the cap is skipped even if it
        // would have been a cache hit.
        if round.requests >= MAX_REQUESTS {
            round.not_run.push(format!(
                "{} on {source} ({})",
                req.signal.as_str(),
                req.tool
            ));
            return Ok(None);
        }
        if let Some(reason) = self.refusal(&spec) {
            self.step(
                "fetch",
                json!({
                    "source": source,
                    "tool": req.tool,
                    "arguments": req.arguments,
                    "widening": widening,
                    "error": reason,
                }),
            )
            .await?;
            round
                .failed
                .push(format!("{source}/{}: {reason}", req.tool));
            return Ok(None);
        }
        round.used_selectors.push(
            req.arguments["query"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
        );
        // Sequential; the spec's 4 in flight per source when a round's wall time matters.
        let outcome = self.gateway(&spec, &req.arguments).await?;
        match outcome {
            Outcome::Stored {
                evidence_id,
                raw,
                cached_at,
                ..
            } => {
                if cached_at.is_none() {
                    round.requests += 1;
                    self.used.requests += 1;
                }
                self.step(
                    "fetch",
                    json!({
                        "source": source,
                        "tool": req.tool,
                        "arguments": req.arguments,
                        "widening": widening,
                        "evidence_id": evidence_id,
                        "cached": cached_at.is_some(),
                    }),
                )
                .await?;
                Ok(Some((evidence_id, raw)))
            }
            Outcome::Failed { message, .. } => {
                round.requests += 1;
                self.used.requests += 1;
                self.step(
                    "fetch",
                    json!({
                        "source": source,
                        "tool": req.tool,
                        "arguments": req.arguments,
                        "widening": widening,
                        "error": message,
                        "cached": false,
                    }),
                )
                .await?;
                round
                    .failed
                    .push(format!("{source}/{}: {message}", req.tool));
                Ok(None)
            }
        }
    }

    /// Store a selector found by widening as a learned alias, proven by the evidence of the
    /// probe that returned data; from then on it counts as unverified in this run.
    async fn learn(&mut self, entity: &PlanEntity, source: &str, selector: &str, evidence_id: i64) {
        let entry = json!({
            "entity": entity.name,
            "kind": entity.kind.as_str(),
            "source": source,
            "selector": selector,
            "evidence_id": evidence_id,
        });
        let stored = match self.conn().await {
            Ok(mut conn) => self.store_entry(&mut conn, &entry, "learned").await.is_ok(),
            Err(_) => false,
        };
        match stored {
            true => self.unverified.push(selector.to_string()),
            false => {
                tracing::warn!(run = %self.run_id, source, "learned alias not stored");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use basile_domain::memory::EntityKind;
    use basile_domain::plan::Window;

    fn spec(source: &str, tool: &str) -> ToolSpec {
        ToolSpec {
            name: tool.to_string(),
            source: source.to_string(),
            tool: tool.to_string(),
            description: String::new(),
            input_schema: json!({}),
            read: false,
        }
    }

    fn spec_read(source: &str, tool: &str) -> ToolSpec {
        ToolSpec {
            name: tool.to_string(),
            source: source.to_string(),
            tool: tool.to_string(),
            description: String::new(),
            input_schema: json!({}),
            read: true,
        }
    }

    #[test]
    fn generic_listing_interleaves_sources() {
        let specs = [
            spec_read("a", "x"),
            spec_read("a", "y"),
            spec_read("a", "z"),
            spec_read("b", "w"),
        ];
        let refs: Vec<&ToolSpec> = specs.iter().collect();
        let section = generic_tools_section(&refs);
        let tools: Vec<&str> = section
            .lines()
            .skip(1)
            .filter_map(|line| line.strip_prefix("- ")?.split(':').next())
            .collect();
        assert_eq!(tools, ["a/x", "b/w", "a/y", "a/z"]);
    }

    #[test]
    fn generic_listing_compacts_schemas() {
        let mut spec = spec_read("s", "t");
        spec.description = "Run a\n  query.".to_string();
        spec.input_schema = json!({
            "type": "object",
            "required": ["query"],
            "properties": {
                "query": { "type": "string", "description": "LogsQL expression" },
                "limit": { "type": "integer" },
                "mode": { "enum": ["fast", "slow"] }
            }
        });
        let section = generic_tools_section(&[&spec]);
        assert!(section.contains("- s/t: Run a query. Args: "));
        assert!(section.contains("query*:string (LogsQL expression)"));
        assert!(section.contains("limit:integer"));
        assert!(section.contains("mode:fast|slow"));
        assert!(!section.contains("\"properties\""));
    }

    #[test]
    fn generic_listing_keeps_every_source_under_the_cap() {
        let mut specs = Vec::new();
        for (source, count) in [("a", 400), ("b", 3)] {
            for i in 0..count {
                let mut spec = spec_read(source, &format!("tool_{i}"));
                spec.description = "x".repeat(160);
                specs.push(spec);
            }
        }
        let refs: Vec<&ToolSpec> = specs.iter().collect();
        let section = generic_tools_section(&refs);
        assert!(section.contains("- b/tool_2:"));
        assert!(section.contains("more tools not listed"));
        assert!(section.chars().count() <= GENERIC_TOOLS_MAX_CHARS);
    }

    #[test]
    fn generic_listing_compacts_before_dropping_tools() {
        let schema = json!({
            "type": "object",
            "properties": {
                "a1": { "type": "string", "description": "y".repeat(80) },
                "a2": { "type": "string", "description": "y".repeat(80) },
                "a3": { "type": "string", "description": "y".repeat(80) },
                "a4": { "type": "string", "description": "y".repeat(80) },
                "a5": { "type": "string", "description": "y".repeat(80) }
            },
            "required": ["a1"]
        });
        let mut specs = Vec::new();
        for i in 0..53 {
            let mut spec = spec_read("g", &format!("tool_{i}"));
            spec.description = "x".repeat(160);
            spec.input_schema = schema.clone();
            specs.push(spec);
        }
        let refs: Vec<&ToolSpec> = specs.iter().collect();
        let section = generic_tools_section(&refs);
        assert!(section.contains("- g/tool_52:"));
        assert!(section.contains("a1*:string; a2:string"));
        assert!(!section.contains("more tools not listed"));
        assert!(!section.contains("yyyy"));
        assert!(section.chars().count() <= GENERIC_TOOLS_MAX_CHARS);
    }

    #[test]
    fn searches_counts_answered_evidence_searches() {
        let steps = vec![
            ("memory".to_string(), json!({ "name": "evidence_search" })),
            ("memory".to_string(), json!({ "name": "memory_search" })),
            ("rejected".to_string(), json!({ "name": "evidence_search" })),
            ("memory".to_string(), json!({ "name": "evidence_search" })),
        ];
        assert_eq!(searches(&steps), 2);
    }

    #[test]
    fn adapted_reads_backends() {
        let toolset = vec![
            spec("vm", "query_range"),
            spec("vm", "series"),
            spec("vl", "query"),
            spec("vl", "hits"),
            spec("vl", "stream_field_values"),
            spec("other", "search"),
        ];
        assert_eq!(
            adapted(&toolset, crate::recipe::builtins())
                .into_iter()
                .map(|(source, recipe)| (source, recipe.kind))
                .collect::<Vec<_>>(),
            vec![
                ("vl".to_string(), Kind::Logs),
                ("vm".to_string(), Kind::Metrics),
            ]
        );
    }

    #[test]
    fn fetch_defaults_fill_window_and_sources() {
        let plan = Plan {
            entities: vec![PlanEntity {
                name: "api".to_string(),
                kind: EntityKind::Service,
            }],
            window: Window {
                start: OffsetDateTime::now_utc(),
                end: OffsetDateTime::now_utc(),
            },
            signals: vec![Signal::Activity],
            sources: vec!["vl".to_string()],
            unknown: Vec::new(),
            calls: Vec::new(),
        };
        let filled = with_defaults(json!({}), &plan);
        assert_eq!(filled["window"], serde_json::to_value(plan.window).unwrap());
        assert_eq!(filled["sources"], json!(["vl"]));

        let own = json!({
            "window": {
                "start": "2024-01-01T00:00:00Z",
                "end": "2024-01-02T00:00:00Z"
            }
        });
        let kept = with_defaults(own, &plan);
        assert_eq!(kept["window"]["start"], "2024-01-01T00:00:00Z");
    }

    #[test]
    fn generic_lists_read_tools_of_unadapted_sources() {
        let toolset = vec![
            spec("vm", "query_range"),
            spec("vm", "series"),
            spec_read("es", "search"),
            spec("es", "index_doc"),
            spec("", "internal"),
        ];
        let specs = generic(&toolset, crate::recipe::builtins());
        assert_eq!(
            specs
                .iter()
                .map(|s| (s.source.as_str(), s.tool.as_str()))
                .collect::<Vec<_>>(),
            vec![("es", "search")]
        );
    }

    #[test]
    fn allowed_sources_puts_adapted_first() {
        let toolset = vec![
            spec("b", "query_range"),
            spec("b", "series"),
            spec_read("a", "search"),
        ];
        assert_eq!(
            allowed_sources(&toolset, crate::recipe::builtins()),
            vec!["b".to_string(), "a".to_string()]
        );
    }

    #[test]
    fn metrics_order_puts_name_based_signals_first() {
        assert_eq!(
            metrics_order(&[
                Signal::Jobs,
                Signal::Errors,
                Signal::Saturation,
                Signal::Activity
            ]),
            vec![
                Signal::Activity,
                Signal::Errors,
                Signal::Jobs,
                Signal::Saturation
            ]
        );
    }

    #[test]
    fn scopes_without_fan_out_is_one_unscoped_pass() {
        assert_eq!(scopes(None), vec![None]);
    }

    #[test]
    fn scopes_repeats_per_value() {
        let fan_out = FanOut {
            argument: "tenant".to_string(),
            values: vec!["0:0".to_string(), "0:1".to_string()],
        };
        assert_eq!(
            scopes(Some(&fan_out)),
            vec![
                Some(("tenant".to_string(), "0:0".to_string())),
                Some(("tenant".to_string(), "0:1".to_string())),
            ]
        );
    }

    #[test]
    fn scoped_labels_the_subject() {
        assert_eq!(scoped("kopia", &None), "kopia");
        assert_eq!(
            scoped("kopia", &Some(("tenant".to_string(), "0:1".to_string()))),
            "kopia [tenant=0:1]"
        );
    }

    #[test]
    fn requirement_sentence_survives_compact_hints() {
        let schema = json!({
            "type": "object",
            "properties": {
                "stepSeconds": {
                    "type": "integer",
                    "description": "The time series step size in seconds. Required if queryType is 'range', ignored if queryType is 'instant'"
                },
                "limit": { "type": "integer", "description": "Maximum number of lines to return" }
            }
        });
        let args0 = tool_args(&schema, 0);
        assert!(args0.contains("Required if queryType is 'range'"));
        assert!(!args0.contains("Maximum"));
        assert!(tool_args(&schema, 40).contains("Required if queryType"));
    }
}

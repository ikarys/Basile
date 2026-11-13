//! One agent run: ask the model, execute its tool calls, record every step, stop on budget.
//!
//! The step log is the source of truth. Each turn rebuilds the conversation from it, so a run
//! interrupted by a lost lease resumes exactly where it stopped. Tool output is hostile: it is
//! redacted before it is stored, capped, and only a digest reaches the model. Neither
//! tool output nor error text is ever logged. Raw output is returned in full only by
//! `GET /api/evidence/{id}`; `evidence_search` pages (redacted, at most `search_max_chars`)
//! are stored in the run's `memory` steps and are visible to the same case audience.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use basile_domain::citations;
use basile_domain::memory::{
    ENTITY_MAX_CHARS, EntityKind, NOTE_MAX_CHARS, PROPOSE_MAX_ENTRIES, ProofEvidence,
    QUERY_MAX_CHARS, Refusal, RelationKind, SELECTOR_MAX_CHARS, Signal, check_entry, check_name,
    check_note, check_proof, has_data, selector_used,
};
use basile_domain::run::{Budget, RunStatus, Used};
use basile_domain::settings::Settings;
use basile_forensics::{SIMILAR_MIN, cap, cooccur, digest, redact, render_cooccur, similar};
use basile_store::cases::{self, NewEvidence};
use basile_store::map::{self, Forgot};
use basile_store::relations::{self, NewRelation, Recorded};
use basile_store::source_cache::{self, Cached};
use basile_store::{PgConnection, settings, usage, users};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::Precinct;
use crate::cache;
use crate::leads;
use crate::prompt::{self, BUDGET_NOTICE};
use crate::toolset::{ToolKit, ToolSpec};

/// Stored tool output is capped at this many characters.
const RAW_MAX_CHARS: usize = 200_000;
/// A tool's error message handed back to the model is cut at this many characters.
const ERROR_MAX_CHARS: usize = 1_000;
/// One search line is cut at this many characters.
const SEARCH_LINE_CHARS: usize = 300;
/// Longest `evidence_search` query.
const SEARCH_QUERY_MAX_CHARS: usize = 128;
const CITATION_NOTICE: &str = "Your answer cites evidence that does not exist in this case:";
const EMPTY_NOTICE: &str = "Your answer was empty. Give a final answer, or call a tool.";
const CUT_NOTICE: &str = "Your answer was cut by the output limit. Write the complete final answer again, shorter, without long reasoning.";
/// Appended to an answer still cut after the retry, so the reader knows it is incomplete.
const CUT_MARK: &str = "\n\n_[Answer cut by the model output limit.]_";

/// The OpenAI finish reason of a reply stopped by `max_tokens`.
fn was_cut(completion: &basile_connectors::llm::Completion) -> bool {
    completion.finish_reason == "length"
}

/// Raised when the run reached a terminal state under us (cancelled elsewhere, or finished by
/// another worker); the loop stops without treating it as a failure.
#[derive(Debug)]
struct RunEnded;

impl std::fmt::Display for RunEnded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("run already ended")
    }
}

impl std::error::Error for RunEnded {}

#[derive(Clone, Debug, PartialEq)]
struct Call {
    id: String,
    name: String,
    arguments: String,
}

struct Ctx<'a> {
    p: &'a Precinct,
    run_id: Uuid,
    case_id: Uuid,
    actor: String,
    /// The system prompt of the case kind.
    system: &'static str,
    tool_kit: ToolKit,
    toolset: Vec<ToolSpec>,
    /// Selectors of unverified map entries, read once when the run starts.
    unverified: Vec<String>,
    /// Messages of the case's earlier runs, replayed as the model saw them.
    history: Vec<Value>,
    /// Read once when the run starts, so an edit in the settings page never changes a run in flight.
    settings: Settings,
    budget: Budget,
    used: Used,
    base_seconds: u64,
    started: Instant,
}

/// Drive a run to a terminal state. Returns `Ok` when the run ended or was already ended; an
/// `Err` is an infrastructure failure after which the job may be retried (the log resumes it).
pub async fn execute(p: &Precinct, run_id: Uuid) -> anyhow::Result<()> {
    let mut conn = basile_store::acquire(&p.pool).await?;
    let Some(run) = cases::get_run(&mut conn, run_id).await? else {
        anyhow::bail!("run not found");
    };
    if RunStatus::parse(&run.status).is_none_or(RunStatus::is_terminal) {
        return Ok(());
    }
    let case_id = run.case_id.0;
    let case = cases::get(&mut conn, case_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("case not found"))?;
    let actor = users::get(&mut conn, case.created_by.0)
        .await?
        .map_or_else(|| "unknown".to_string(), |user| user.subject.to_string());
    let mut history = Vec::new();
    let compact = evidence_texts(&mut conn, case_id).await?;
    for earlier in cases::runs_for_case(&mut conn, case_id).await? {
        if earlier.id.0 == run_id {
            break;
        }
        let steps = cases::steps_after(&mut conn, earlier.id.0, -1)
            .await?
            .into_iter()
            .map(|s| ((*s.kind).to_string(), s.payload.0))
            .collect::<Vec<_>>();
        history.extend(prompt::earlier_turn(&steps, &compact));
    }
    let settings = settings::load(&mut conn).await?;
    let declaration = p
        .declaration(&case.kind)
        .ok_or_else(|| anyhow::anyhow!("no component for case kind"))?;
    let toolset: Vec<ToolSpec> = serde_json::from_value(run.toolset.0.clone())?;
    let sources = sources_of(&toolset);
    let unverified = unverified_selectors(
        &map::usable(&mut conn, &sources).await?,
        &relations::usable(&mut conn).await?,
    );
    drop(conn);

    let used: Used = serde_json::from_value(run.used.0.clone())?;
    let mut ctx = Ctx {
        p,
        run_id,
        case_id,
        actor,
        system: declaration.system_prompt,
        tool_kit: declaration.tool_kit,
        toolset,
        unverified,
        history,
        settings,
        budget: serde_json::from_value(run.budget.0.clone())?,
        base_seconds: used.seconds,
        used,
        started: Instant::now(),
    };
    match ctx.drive().await {
        Err(error) if error.is::<RunEnded>() => Ok(()),
        other => other,
    }
}

impl Ctx<'_> {
    async fn conn(&self) -> anyhow::Result<impl std::ops::DerefMut<Target = PgConnection>> {
        Ok(basile_store::acquire(&self.p.pool).await?)
    }

    /// Persist status and usage; false when the run is already terminal.
    async fn set(
        &self,
        status: RunStatus,
        conclusion: Option<&str>,
        unsupported: Option<&[i64]>,
        error: Option<&str>,
    ) -> anyhow::Result<bool> {
        let mut conn = self.conn().await?;
        Ok(cases::set_run_state(
            &mut conn,
            self.run_id,
            status,
            serde_json::to_value(self.used)?,
            conclusion,
            unsupported,
            error,
        )
        .await?)
    }

    async fn finish(
        &self,
        status: RunStatus,
        conclusion: Option<&str>,
        unsupported: Option<&[i64]>,
        error: Option<&str>,
    ) -> anyhow::Result<()> {
        self.set(status, conclusion, unsupported, error).await?;
        Ok(())
    }

    async fn fail(&self, code: &str) -> anyhow::Result<()> {
        self.finish(RunStatus::Failed, None, None, Some(code)).await
    }

    async fn step(&mut self, kind: &str, payload: Value) -> anyhow::Result<()> {
        let mut conn = self.conn().await?;
        cases::append_step(&mut conn, self.run_id, kind, payload).await?;
        drop(conn);
        if self.set(RunStatus::Running, None, None, None).await? {
            Ok(())
        } else {
            Err(RunEnded.into())
        }
    }

    async fn steps(&self) -> anyhow::Result<Vec<(String, Value)>> {
        let mut conn = self.conn().await?;
        Ok(cases::steps_after(&mut conn, self.run_id, -1)
            .await?
            .into_iter()
            .map(|s| ((*s.kind).to_string(), s.payload.0))
            .collect())
    }

    async fn drive(&mut self) -> anyhow::Result<()> {
        if !self.set(RunStatus::Running, None, None, None).await? {
            return Ok(());
        }
        loop {
            if self.cancelled().await? {
                return self.finish(RunStatus::Cancelled, None, None, None).await;
            }

            let steps = self.steps().await?;
            if let Some((_, payload)) = steps.last().filter(|(kind, _)| kind == "conclusion") {
                return self.resume_concluded(&steps, payload).await;
            }
            let pending = pending_calls(&steps);
            if !pending.is_empty() {
                for call in pending {
                    if self.cancelled().await? {
                        break;
                    }
                    self.handle_call(call).await?;
                }
                continue;
            }

            self.used.seconds = self.base_seconds + self.started.elapsed().as_secs();
            if self.budget.exhausted(&self.used) {
                return self.wrap_up(&steps).await;
            }
            if let Some(done) = self.ask(&steps).await? {
                return done;
            }
        }
    }

    async fn cancelled(&self) -> anyhow::Result<bool> {
        let mut conn = self.conn().await?;
        Ok(cases::get_run(&mut conn, self.run_id)
            .await?
            .is_some_and(|run| run.cancel_requested.0))
    }

    /// A crash after the conclusion step but before the run state: finish from the log, without
    /// another model call.
    async fn resume_concluded(
        &self,
        steps: &[(String, Value)],
        conclusion: &Value,
    ) -> anyhow::Result<()> {
        let exhausted = steps
            .iter()
            .any(|(kind, p)| kind == "notice" && p["text"] == BUDGET_NOTICE);
        let unsupported: Vec<i64> =
            serde_json::from_value(conclusion["unsupported"].clone()).unwrap_or_default();
        let status = if exhausted {
            RunStatus::BudgetExhausted
        } else {
            RunStatus::Succeeded
        };
        self.finish(
            status,
            conclusion["text"].as_str(),
            Some(&unsupported),
            None,
        )
        .await
    }

    /// One model turn. `Some` ends the loop with that outcome.
    async fn ask(
        &mut self,
        steps: &[(String, Value)],
    ) -> anyhow::Result<Option<anyhow::Result<()>>> {
        let Some(llm) = self.p.llm.clone() else {
            return Ok(Some(self.fail("llm_not_configured").await));
        };
        let messages = self.request_messages(steps).await?;
        let tools = prompt::tools_json(&self.toolset);
        let completion = match llm.chat(self.system, messages, tools).await {
            Ok(completion) => completion,
            Err(error) => {
                self.log_model_error(&error);
                return Ok(Some(self.fail("model_error").await));
            }
        };
        self.record(&completion, llm.model()).await?;

        let calls: Vec<Call> = completion
            .tool_calls
            .iter()
            .enumerate()
            .map(|(i, call)| Call {
                id: if call.id.is_empty() {
                    format!("call_{i}")
                } else {
                    call.id.clone()
                },
                name: call.name.clone(),
                arguments: call.arguments.clone(),
            })
            .collect();
        if calls.is_empty() {
            return self
                .conclude(steps, &completion.content, was_cut(&completion))
                .await;
        }
        let listed: Vec<Value> = calls
            .iter()
            .map(|c| json!({ "id": c.id, "name": c.name, "arguments": c.arguments }))
            .collect();
        self.step(
            "assistant",
            json!({ "content": completion.content, "tool_calls": listed }),
        )
        .await?;
        Ok(None)
    }

    /// Only the class of a model error is logged: its text can echo the prompt or the response.
    fn log_model_error(&self, error: &anyhow::Error) {
        let text = error.to_string();
        let class = if text.contains("did not answer") {
            "timeout"
        } else if text.contains("LLM HTTP") {
            "http_status"
        } else if text.contains("bad SSE chunk") || text.contains("LLM error") {
            "parse"
        } else {
            "other"
        };
        tracing::warn!(run = %self.run_id, class, "model call failed");
    }

    async fn record(
        &mut self,
        completion: &basile_connectors::llm::Completion,
        model: &str,
    ) -> anyhow::Result<()> {
        // Cached input is billed at a fraction; counting it would let history exhaust every turn.
        self.used.tokens = self.used.tokens.saturating_add(uncached_tokens(
            completion.prompt_tokens,
            completion.cached_tokens,
            completion.completion_tokens,
        ));
        let to_i64 = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
        let mut conn = self.conn().await?;
        usage::record(
            &mut conn,
            &self.actor,
            "detective",
            model,
            to_i64(completion.prompt_tokens),
            to_i64(completion.completion_tokens),
            to_i64(completion.cached_tokens),
        )
        .await?;
        Ok(())
    }

    /// The earlier turns followed by this run's steps.
    async fn request_messages(&self, steps: &[(String, Value)]) -> anyhow::Result<Vec<Value>> {
        let mut conn = self.conn().await?;
        let compact = evidence_texts(&mut conn, self.case_id).await?;
        let mut messages = self.history.clone();
        messages.extend(prompt::messages(steps, &compact));
        Ok(messages)
    }

    /// A final answer: one correction round for citations that point nowhere, then it stands
    /// with the offending ids flagged.
    async fn conclude(
        &mut self,
        steps: &[(String, Value)],
        text: &str,
        cut: bool,
    ) -> anyhow::Result<Option<anyhow::Result<()>>> {
        let mut text = text.to_string();
        if cut {
            let asked = steps
                .iter()
                .any(|(kind, p)| kind == "notice" && p["text"] == CUT_NOTICE);
            if !asked {
                self.step("assistant", json!({ "content": text, "tool_calls": [] }))
                    .await?;
                self.step("notice", json!({ "text": CUT_NOTICE })).await?;
                return Ok(None);
            }
            if !text.trim().is_empty() {
                text.push_str(CUT_MARK);
            }
        }
        let text = text.as_str();
        if text.trim().is_empty() {
            let asked = steps
                .iter()
                .any(|(kind, p)| kind == "notice" && p["text"] == EMPTY_NOTICE);
            if asked {
                return self.wrap_up(steps).await.map(|()| Some(Ok(())));
            }
            self.step("assistant", json!({ "content": text, "tool_calls": [] }))
                .await?;
            self.step("notice", json!({ "text": EMPTY_NOTICE })).await?;
            return Ok(None);
        }
        let unsupported = self.unsupported(text).await?;
        let corrected = steps.iter().any(|(kind, payload)| {
            kind == "notice"
                && payload["text"]
                    .as_str()
                    .is_some_and(|t| t.starts_with(CITATION_NOTICE))
        });
        if !unsupported.is_empty() && !corrected {
            self.step("assistant", json!({ "content": text, "tool_calls": [] }))
                .await?;
            let ids = unsupported
                .iter()
                .map(|id| format!("E-{id}"))
                .collect::<Vec<_>>()
                .join(", ");
            self.step(
                "notice",
                json!({ "text": format!("{CITATION_NOTICE} {ids}. Cite only evidence ids you were given, or drop the claim.") }),
            )
            .await?;
            return Ok(None);
        }
        let text = self.with_confidence(text).await?;
        self.step(
            "conclusion",
            json!({ "text": text, "unsupported": unsupported }),
        )
        .await?;
        self.finish(RunStatus::Succeeded, Some(&text), Some(&unsupported), None)
            .await?;
        Ok(Some(Ok(())))
    }

    /// The model text with the platform confidence of the best live lead appended.
    async fn with_confidence(&self, text: &str) -> anyhow::Result<String> {
        let mut conn = self.conn().await?;
        Ok(
            match leads::conclusion_confidence(&mut conn, self.case_id).await? {
                Some(confidence) => format!("{text}\n\n{confidence}"),
                None => text.to_string(),
            },
        )
    }

    async fn unsupported(&self, text: &str) -> anyhow::Result<Vec<i64>> {
        let mut conn = self.conn().await?;
        let admitted = cases::admitted_ids(&mut conn, self.case_id).await?;
        Ok(citations::invalid(&citations::parse(text), &admitted))
    }

    /// Out of budget: one last model call for a partial answer. It keeps the tool definitions so the
    /// request prefix stays byte-identical for the prompt cache; any tool call in the reply is ignored.
    async fn wrap_up(&mut self, steps: &[(String, Value)]) -> anyhow::Result<()> {
        let noticed = steps
            .last()
            .is_some_and(|(kind, payload)| kind == "notice" && payload["text"] == BUDGET_NOTICE);
        if !noticed {
            self.step("notice", json!({ "text": BUDGET_NOTICE }))
                .await?;
        }
        let steps = self.steps().await?;
        let answer = match self.p.llm.clone() {
            Some(llm) => {
                let messages = self.request_messages(&steps).await?;
                match llm
                    .chat(self.system, messages, prompt::tools_json(&self.toolset))
                    .await
                {
                    Ok(completion) => {
                        self.record(&completion, llm.model()).await?;
                        let mut text = completion.content.clone();
                        if was_cut(&completion) && !text.trim().is_empty() {
                            text.push_str(CUT_MARK);
                        }
                        Some(text)
                    }
                    Err(error) => {
                        self.log_model_error(&error);
                        return self.fail("model_error").await;
                    }
                }
            }
            None => None,
        };
        let Some(text) = answer.filter(|t| !t.trim().is_empty()) else {
            return self
                .finish(RunStatus::BudgetExhausted, None, None, None)
                .await;
        };
        let unsupported = self.unsupported(&text).await?;
        let text = self.with_confidence(&text).await?;
        self.step(
            "conclusion",
            json!({ "text": text, "unsupported": unsupported }),
        )
        .await?;
        self.finish(
            RunStatus::BudgetExhausted,
            Some(&text),
            Some(&unsupported),
            None,
        )
        .await
    }

    /// An internal memory tool: a `memory` step, no evidence row. It reads only what the run already
    /// holds, so it is not a tool call of the budget; tokens and wall time still bound it.
    async fn handle_memory(
        &mut self,
        call: &Call,
        spec: &ToolSpec,
        arguments: &Value,
    ) -> anyhow::Result<()> {
        let text = self.memory_call(spec, arguments).await;
        self.step(
            "memory",
            json!({ "call_id": call.id, "name": call.name, "text": text }),
        )
        .await
    }

    async fn handle_call(&mut self, call: Call) -> anyhow::Result<()> {
        let answer = |kind: &'static str, key: &'static str, value: &str| {
            (
                kind,
                json!({ "call_id": call.id, "name": call.name, key: value }),
            )
        };
        let Some(spec) = self.toolset.iter().find(|s| s.name == call.name).cloned() else {
            let (kind, payload) = answer("rejected", "reason", "tool not available");
            return self.step(kind, payload).await;
        };
        self.used.seconds = self.base_seconds + self.started.elapsed().as_secs();
        if self.used.tool_calls >= self.budget.max_tool_calls
            || self.used.seconds >= self.budget.max_seconds
        {
            let (kind, payload) = answer("rejected", "reason", "budget reached");
            return self.step(kind, payload).await;
        }
        let arguments = if call.arguments.trim().is_empty() {
            Ok(json!({}))
        } else {
            serde_json::from_str::<Value>(&call.arguments)
        };
        let Some(arguments) = arguments.ok().filter(Value::is_object) else {
            let (kind, payload) = answer("tool_error", "message", "invalid arguments");
            return self.step(kind, payload).await;
        };

        if spec.source.is_empty() {
            return self.handle_memory(&call, &spec, &arguments).await;
        }

        let mut conn = self.conn().await?;
        let earlier = cases::evidence_for_case(&mut conn, self.case_id)
            .await?
            .into_iter()
            .find(|e| {
                e.run_id.0 == self.run_id
                    && *e.source == *spec.source
                    && *e.tool == *spec.tool
                    && e.arguments.0 == arguments
            });
        drop(conn);
        if let Some(id) = earlier.and_then(|e| e.id.0) {
            return self
                .step(
                    "repeat",
                    json!({ "call_id": call.id, "name": call.name, "evidence_id": id }),
                )
                .await;
        }

        // After the toolset check above: a cached answer is only ever served to a run that is
        // allowed to call the tool.
        let cache_key = spec
            .read
            .then(|| cache::key(&spec.source, &spec.tool, &arguments, Utc::now()));
        if self
            .serve_cached(&call, &spec, &arguments, cache_key.as_ref())
            .await?
        {
            return Ok(());
        }

        self.used.tool_calls += 1;
        let args = arguments.as_object().cloned().unwrap_or_default();
        let outcome = match self.p.mcp.snapshot().iter().find(|s| s.id == spec.source) {
            Some(server) => server.call_tool(&spec.tool, args).await,
            None => Err(anyhow::anyhow!("unknown source")),
        };
        let result = match outcome {
            Ok(result) => result,
            Err(error) => {
                tracing::warn!(run = %self.run_id, source = %spec.source, "tool call failed");
                let message = if error.to_string().contains("timed out") {
                    "timed out"
                } else {
                    "source unavailable"
                };
                self.count_use(&spec.source, &arguments, false).await;
                let (kind, mut payload) = answer("tool_error", "message", message);
                payload["source"] = json!(spec.source);
                return self.step(kind, payload).await;
            }
        };
        if result["isError"].as_bool().unwrap_or(false) {
            self.count_use(&spec.source, &arguments, false).await;
            let message = tool_error_message(&result);
            let (kind, mut payload) = answer("tool_error", "message", &message);
            payload["source"] = json!(spec.source);
            return self.step(kind, payload).await;
        }

        // Scrubbed before hashing so the stored hash matches the stored text.
        let stored = redact(&cases::scrub(&extract_text(&result)));
        self.count_answer(&spec.source, &arguments, &stored).await;
        let raw_chars = i64::try_from(stored.chars().count()).unwrap_or(i64::MAX);
        let (raw, truncated) = cap(&stored, RAW_MAX_CHARS);
        let fetched = Cached {
            raw,
            raw_chars,
            truncated,
            fetched_at: Utc::now(),
        };
        self.cache_put(cache_key.as_ref(), &spec, &fetched).await;
        self.add_result(&call, &spec, arguments, fetched, None)
            .await
    }

    /// Answer from the cache when it holds the key; false on a miss, without a key (not a read
    /// tool) or when the cache fails. No source call is made, so no tool-call budget is used and no map counters are touched.
    async fn serve_cached(
        &mut self,
        call: &Call,
        spec: &ToolSpec,
        arguments: &Value,
        cache_key: Option<&(String, cache::Window)>,
    ) -> anyhow::Result<bool> {
        let Some((key, _)) = cache_key else {
            return Ok(false);
        };
        let found = async {
            let mut conn = self.conn().await?;
            anyhow::Ok(source_cache::get(&mut conn, key).await?)
        };
        let hit = match found.await {
            Ok(Some(hit)) => hit,
            Ok(None) => return Ok(false),
            Err(_) => {
                tracing::warn!(run = %self.run_id, source = %spec.source, "source cache unavailable");
                return Ok(false);
            }
        };
        let at = hit.fetched_at;
        self.add_result(call, spec, arguments.clone(), hit, Some(at))
            .await?;
        Ok(true)
    }

    /// A failure is logged without the arguments or the answer and never fails the call.
    async fn cache_put(
        &self,
        cache_key: Option<&(String, cache::Window)>,
        spec: &ToolSpec,
        answer: &Cached,
    ) {
        let Some((key, window)) = cache_key else {
            return;
        };
        let ttl = cache::ttl(*window, &self.settings);
        let stored = async {
            let mut conn = self.conn().await?;
            anyhow::Ok(
                source_cache::put(&mut conn, key, &spec.source, &spec.tool, answer, ttl).await?,
            )
        };
        if stored.await.is_err() {
            tracing::warn!(run = %self.run_id, source = %spec.source, "source cache unavailable");
        }
    }

    /// Store an answer as evidence of this case and record the `tool_result` step.
    async fn add_result(
        &mut self,
        call: &Call,
        spec: &ToolSpec,
        arguments: Value,
        answer: Cached,
        cached_at: Option<DateTime<Utc>>,
    ) -> anyhow::Result<()> {
        let Cached {
            raw,
            raw_chars,
            truncated,
            ..
        } = answer;
        let via_unverified = self.unverified.iter().any(|s| selector_used(s, &arguments));
        let hints = if self.tool_kit == ToolKit::Discovery {
            render_cooccur(&cooccur(&raw))
        } else {
            String::new()
        };
        let mut conn = self.conn().await?;
        let evidence_id = cases::add_evidence(
            &mut conn,
            NewEvidence {
                case_id: self.case_id,
                run_id: self.run_id,
                source: spec.source.clone(),
                tool: spec.tool.clone(),
                arguments,
                raw_sha256: format!("{:x}", Sha256::digest(raw.as_bytes())),
                compact: digest(&raw, truncated, self.settings.digest_max_chars),
                raw,
                raw_chars,
                truncated,
                admission: "admitted".to_string(),
                via_unverified,
            },
        )
        .await?;
        drop(conn);
        let mut payload = json!({
            "call_id": call.id,
            "name": call.name,
            "evidence_id": evidence_id,
            "raw_chars": raw_chars,
            "truncated": truncated,
        });
        if let Some(at) = cached_at {
            payload["cached_at"] = json!(at.to_rfc3339());
        }
        if !hints.is_empty() {
            payload["cooccur"] = json!(hints);
        }
        self.step("tool_result", payload).await
    }
}

impl Ctx<'_> {
    /// An empty answer proves nothing about an alias: neither a hit nor a miss.
    async fn count_answer(&self, source: &str, arguments: &Value, answer: &str) {
        if has_data(answer) {
            self.count_use(source, arguments, true).await;
        }
    }

    /// A failure here is logged without the arguments and never fails the run.
    async fn count_use(&self, source: &str, arguments: &Value, success: bool) {
        let counted = async {
            let mut conn = self.conn().await?;
            map::record_use(&mut conn, source, arguments, success).await?;
            anyhow::Ok(())
        };
        if counted.await.is_err() {
            tracing::warn!(run = %self.run_id, source, "map counters not updated");
        }
    }

    /// The sources this run may read the map of and write to.
    fn run_sources(&self) -> Vec<String> {
        sources_of(&self.toolset)
    }

    /// Run one internal memory tool and return the JSON text the model reads. Arguments are
    /// hostile model output; a failure of any kind is an answer, never a failed run. Selectors,
    /// notes, reasons and queries are never logged.
    async fn memory_call(&self, spec: &ToolSpec, args: &Value) -> String {
        let answer = if spec.tool == "evidence_search" {
            self.evidence_search(args).await
        } else if leads::is_lead_tool(&spec.tool) {
            self.lead_tool(&spec.tool, args).await
        } else {
            self.memory_run(&spec.tool, args)
                .await
                .map(|answer| answer.to_string())
        };
        match answer {
            Ok(answer) => answer,
            Err(_) => {
                tracing::warn!(run = %self.run_id, tool = %spec.tool, "memory tool failed");
                json!({ "refused": STORE_FAILED }).to_string()
            }
        }
    }

    /// A lead tool in its own transaction, so it holds the case lock until the write is committed.
    async fn lead_tool(&self, tool: &str, args: &Value) -> anyhow::Result<String> {
        let mut tx = basile_store::begin(&self.p.pool).await?;
        let answer = leads::tool(&mut tx, self.case_id, tool, args).await?;
        basile_store::commit(tx).await?;
        Ok(answer)
    }

    /// Read the stored raw of one evidence row of this case. Plain text on success, the memory
    /// tools' `{"refused": ...}` otherwise; the query is hostile and only ever matched literally.
    async fn evidence_search(&self, args: &Value) -> anyhow::Result<String> {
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
        let mut conn = self.conn().await?;
        let found = cases::get_evidence(&mut conn, id)
            .await?
            .filter(|e| e.case_id.0 == self.case_id);
        let Some(evidence) = found else {
            return refuse("No such evidence in this case.");
        };
        Ok(search_page(
            &evidence.raw.0,
            query,
            page,
            id,
            self.settings.search_page_lines,
            self.settings.search_max_chars,
        ))
    }

    async fn memory_run(&self, tool: &str, args: &Value) -> anyhow::Result<Value> {
        let sources = self.run_sources();
        let mut conn = self.conn().await?;
        match tool {
            "memory_search" => self.memory_search(&mut conn, &sources, args).await,
            "memory_remember" => Ok(match self.store_entry(&mut conn, args, "learned").await {
                Ok(id) => json!({ "stored": id }),
                Err(message) => json!({ "refused": message }),
            }),
            "memory_forget" => self.memory_forget(&mut conn, &sources, args).await,
            "memory_relate" => self.memory_relate(&mut conn, args).await,
            "memory_propose" => self.propose(&mut conn, args, &sources).await,
            _ => Ok(json!({ "refused": "Unknown memory tool." })),
        }
    }

    async fn memory_search(
        &self,
        conn: &mut PgConnection,
        sources: &[String],
        args: &Value,
    ) -> anyhow::Result<Value> {
        let query: String = str_arg(args, "query")
            .trim()
            .chars()
            .take(QUERY_MAX_CHARS)
            .collect();
        let (aliases, notes) = map::search(conn, sources, &query).await?;
        let aliases_json = aliases
            .iter()
            .map(|a| {
                json!({
                    "id": a.id,
                    "entity": a.entity,
                    "kind": a.kind,
                    "source": a.source,
                    "selector": a.selector,
                    "confirmed": a.status == "confirmed",
                })
            })
            .collect::<Vec<_>>();
        let notes_json = notes
            .iter()
            .map(|n| json!({ "source": n.source, "body": n.body }))
            .collect::<Vec<_>>();

        if !aliases.is_empty() || !notes.is_empty() {
            return Ok(json!({ "aliases": aliases_json, "notes": notes_json }));
        }

        // The fuzzy fallback runs only when the exact search found nothing, so a hit is never diluted.
        let usable = map::usable(conn, sources).await?;
        let mut pairs: Vec<(&String, &String)> =
            usable.iter().map(|a| (&a.entity, &a.kind)).collect();
        pairs.sort();
        pairs.dedup();

        let mut scores: HashMap<String, f64> = HashMap::new();
        let mut candidates: Vec<(&String, &String, f64)> = Vec::new();
        for (entity, kind) in pairs {
            let score = scores
                .entry(entity.to_string())
                .or_insert_with(|| similar(&query, entity));
            if *score >= SIMILAR_MIN {
                candidates.push((entity, kind, *score));
            }
        }

        candidates.sort_by(|a, b| b.2.total_cmp(&a.2).then_with(|| a.0.cmp(b.0)));
        let lines = candidates
            .into_iter()
            .take(10)
            .map(|(entity, kind, score)| format!("{entity} ({kind}) [similar name, {score:.2}]"))
            .collect::<Vec<_>>();

        Ok(json!({
            "aliases": aliases_json,
            "notes": notes_json,
            "similar": lines,
        }))
    }

    async fn memory_forget(
        &self,
        conn: &mut PgConnection,
        sources: &[String],
        args: &Value,
    ) -> anyhow::Result<Value> {
        let has_alias = args.get("alias_id").is_some();
        let has_relation = args.get("relation_id").is_some();

        // Exactly one target type is allowed.
        if has_alias == has_relation {
            return Ok(json!({
                "refused": "Give either alias_id (a map entry) or relation_id (a relation), not both and not neither."
            }));
        }

        if has_alias {
            let Some(id) = args["alias_id"].as_i64() else {
                return Ok(json!({ "refused": "alias_id must be an integer." }));
            };
            return Ok(match map::forget(conn, id, sources).await? {
                Forgot::Rejected => json!({ "rejected": id }),
                Forgot::Missed => json!({ "missed": id }),
                Forgot::Unknown => {
                    json!({ "refused": "No such entry among the map of your sources." })
                }
            });
        }

        let Some(id) = args["relation_id"].as_i64() else {
            return Ok(json!({ "refused": "relation_id must be an integer." }));
        };
        Ok(match relations::forget(conn, id, sources).await? {
            Forgot::Rejected => json!({ "rejected": id }),
            Forgot::Missed => json!({ "missed": id }),
            Forgot::Unknown => json!({ "refused": "No such relation among your sources." }),
        })
    }

    fn checked_entity(name: &str, kind: &str) -> Result<EntityKind, Refusal> {
        check_name(name)?;
        EntityKind::parse(kind).ok_or(Refusal::UnknownKind)
    }

    async fn memory_relate(&self, conn: &mut PgConnection, args: &Value) -> anyhow::Result<Value> {
        let from = args.get("from").unwrap_or(&Value::Null);
        let to = args.get("to").unwrap_or(&Value::Null);

        let from_name = cases::scrub(str_arg(from, "entity").trim());
        let from_kind = str_arg(from, "kind");
        let to_name = cases::scrub(str_arg(to, "entity").trim());
        let to_kind = str_arg(to, "kind");

        let from_kind = match Self::checked_entity(&from_name, from_kind) {
            Ok(kind) => kind,
            Err(refusal) => return Ok(json!({ "refused": refusal.message() })),
        };
        let to_kind = match Self::checked_entity(&to_name, to_kind) {
            Ok(kind) => kind,
            Err(refusal) => return Ok(json!({ "refused": refusal.message() })),
        };

        let from_stored = redact(&from_name);
        let to_stored = redact(&to_name);

        let Some(relation) = RelationKind::parse(str_arg(args, "relation")) else {
            return Ok(json!({
                "refused": "Unknown relation: use runs_in, named_by, ships_to or targets."
            }));
        };

        let content = match str_arg(args, "signal") {
            "content" => true,
            "name" => false,
            _ => return Ok(json!({ "refused": "Unknown signal: use content or name." })),
        };

        let Some(evidence_id) = args["evidence_id"].as_i64() else {
            return Ok(json!({ "refused": "evidence not found in this case" }));
        };
        let Some(evidence) = cases::get_evidence(conn, evidence_id).await? else {
            return Ok(json!({ "refused": "evidence not found in this case" }));
        };
        if evidence.case_id.0 != self.case_id {
            return Ok(json!({ "refused": "evidence not found in this case" }));
        }
        if evidence.admission.to_string() != "admitted" {
            return Ok(json!({ "refused": format!("E-{evidence_id} was rejected by a human") }));
        }

        let support = if content {
            let pair = cooccur(&evidence.raw.0).into_iter().find(|pair| {
                (pair.a.1.eq_ignore_ascii_case(&from_name)
                    && pair.b.1.eq_ignore_ascii_case(&to_name))
                    || (pair.a.1.eq_ignore_ascii_case(&to_name)
                        && pair.b.1.eq_ignore_ascii_case(&from_name))
            });
            let Some(pair) = pair else {
                return Ok(json!({
                    "refused": format!("these two names do not appear together in E-{evidence_id}")
                }));
            };
            i64::from(pair.count)
        } else {
            if similar(&from_name, &to_name) < SIMILAR_MIN {
                return Ok(json!({ "refused": "names are not similar enough" }));
            }
            0
        };
        let signal = if content {
            Signal::Content
        } else {
            Signal::Name
        };

        let recorded = relations::record(
            conn,
            NewRelation {
                from: (&from_stored, from_kind),
                kind: relation,
                to: (&to_stored, to_kind),
                signal,
                support,
                evidence_id: Some(evidence_id),
                origin: "learned",
            },
        )
        .await?;

        Ok(match recorded {
            Recorded::Rejected => json!({ "refused": "a human rejected this relation" }),
            Recorded::Conflict => json!({
                "refused": "an endpoint is the same entity or already known under another kind"
            }),
            Recorded::Created(id) => {
                json!({ "recorded": format!("relation R-{id} recorded (unverified)") })
            }
            Recorded::Seen(id) => {
                json!({ "recorded": format!("relation R-{id} seen again (support {support})") })
            }
        })
    }

    async fn propose(
        &self,
        conn: &mut PgConnection,
        args: &Value,
        sources: &[String],
    ) -> anyhow::Result<Value> {
        let empty = Vec::new();
        let entries = args["entries"].as_array().unwrap_or(&empty);
        let notes = args["notes"].as_array().unwrap_or(&empty);
        if entries.len() > PROPOSE_MAX_ENTRIES || notes.len() > PROPOSE_MAX_ENTRIES {
            return Ok(json!({
                "stored": 0,
                "refused": [{ "kind": "entry", "index": 0, "reason": Refusal::TooManyEntries.message() }],
            }));
        }
        // The cap is per run, counted from the store so a resumed run cannot start over.
        let mut room =
            PROPOSE_MAX_ENTRIES.saturating_sub(map::discovered_in_case(conn, self.case_id).await?);
        let (mut stored, mut refused) = (0, Vec::new());
        for (index, entry) in entries.iter().enumerate() {
            let outcome = if room == 0 {
                Err(Refusal::RunLimit.message())
            } else {
                self.store_entry(conn, entry, "discovered")
                    .await
                    .map(|_| ())
            };
            match outcome {
                Ok(()) => {
                    stored += 1;
                    room -= 1;
                }
                Err(reason) => {
                    refused.push(json!({ "kind": "entry", "index": index, "reason": reason }));
                }
            }
        }
        for (index, note) in notes.iter().enumerate() {
            let source = str_arg(note, "source");
            let body = cases::scrub(str_arg(note, "body").trim());
            let body = redact(&body);
            let checked = if !sources.iter().any(|s| s == source) {
                Err(Refusal::UnknownSource)
            } else if body.chars().count() > NOTE_MAX_CHARS {
                Err(Refusal::NoteLength)
            } else {
                check_note(&body)
            };
            let reason = match checked {
                Err(refusal) => refusal.message(),
                Ok(()) => match map::propose_note(conn, source, &body).await {
                    Ok(()) => {
                        stored += 1;
                        continue;
                    }
                    Err(_) => STORE_FAILED,
                },
            };
            refused.push(json!({ "kind": "note", "index": index, "reason": reason }));
        }
        Ok(json!({ "stored": stored, "refused": refused }))
    }

    /// Check and store one entry under the proof rule. The same trimmed values are checked and
    /// stored; the stored ones are redacted, the proof is checked on the unredacted selector
    /// because that is what the evidence arguments hold. The error is the sentence for the model.
    async fn store_entry(
        &self,
        conn: &mut PgConnection,
        entry: &Value,
        origin: &str,
    ) -> Result<i64, &'static str> {
        let entity = cases::scrub(str_arg(entry, "entity").trim());
        let selector = cases::scrub(str_arg(entry, "selector").trim());
        let source = str_arg(entry, "source");
        let configured: Vec<String> = self.p.mcp.snapshot().iter().map(|s| s.id.clone()).collect();
        let kind = check_entry(
            &entity,
            str_arg(entry, "kind"),
            source,
            &selector,
            &configured,
        )
        .map_err(Refusal::message)?;

        let evidence = match entry["evidence_id"].as_i64() {
            Some(id) => {
                let found = cases::get_evidence(conn, id)
                    .await
                    .map_err(|_| STORE_FAILED)?;
                found.filter(|e| e.case_id.0 == self.case_id)
            }
            None => None,
        };
        // An MCP error never becomes an evidence row, so a found row is a successful call.
        check_proof(
            source,
            &selector,
            evidence.as_ref().map(|e| ProofEvidence {
                source: &e.source,
                arguments: &e.arguments.0,
                raw: &e.raw.0,
            }),
        )
        .map_err(Refusal::message)?;

        let (entity, selector) = (redact(&entity), redact(&selector));
        if entity.chars().count() > ENTITY_MAX_CHARS {
            return Err(Refusal::EntityLength.message());
        }
        if selector.chars().count() > SELECTOR_MAX_CHARS {
            return Err(Refusal::SelectorLength.message());
        }
        let stored = map::store_alias(
            conn,
            &entity,
            kind.as_str(),
            source,
            &selector,
            origin,
            "proposed",
            evidence.and_then(|e| e.id.0),
        )
        .await
        .map_err(|_| STORE_FAILED)?;
        Ok(stored.alias_id)
    }
}

/// One page of the lines of `raw` that contain `query` (all lines when absent), numbered from 1.
/// JSON, even after a line of prose or cut at capture, is pretty-printed first so a one-line
/// answer still has lines. The query is a literal, never compiled; the result stays within `max` characters,
/// header included.
fn search_page(
    raw: &str,
    query: Option<&str>,
    page: usize,
    id: i64,
    lines: usize,
    max: usize,
) -> String {
    let pretty = basile_forensics::embedded_json(raw)
        .or_else(|| basile_forensics::truncated_json(raw))
        .and_then(|v| serde_json::to_string_pretty(&v).ok());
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
        let line: String = line.chars().take(SEARCH_LINE_CHARS).collect();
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

const STORE_FAILED: &str = "The map is unavailable right now.";

fn str_arg<'a>(args: &'a Value, key: &str) -> &'a str {
    args[key].as_str().unwrap_or("")
}

/// Billable tokens of one call. The figures come from the provider, so the sum saturates
/// instead of overflowing.
fn uncached_tokens(prompt: u64, cached: u64, completion: u64) -> u64 {
    (prompt - cached.min(prompt)).saturating_add(completion)
}

/// What the model reads for each piece of evidence of the case.
async fn evidence_texts(
    conn: &mut PgConnection,
    case_id: Uuid,
) -> anyhow::Result<HashMap<i64, String>> {
    Ok(cases::evidence_for_case(conn, case_id)
        .await?
        .into_iter()
        .filter_map(|e| {
            let id = e.id.0?;
            Some((
                id,
                format!(
                    "Evidence E-{id} from {}/{}:\n{}",
                    &*e.source, &*e.tool, e.compact.0
                ),
            ))
        })
        .collect())
}

/// What the model reads for a failed tool. The server's own message ("query must start with a
/// stream filter") lets it fix its arguments instead of retrying blind; it is scrubbed and
/// redacted like any tool output.
fn tool_error_message(result: &Value) -> String {
    let (text, _) = cap(
        &redact(&cases::scrub(&extract_text(result))),
        ERROR_MAX_CHARS,
    );
    match text.trim() {
        "" => "tool failed".to_string(),
        text => format!("tool failed: {text}"),
    }
}

/// The text blocks of an MCP result; anything else is kept as its JSON so nothing is lost.
fn extract_text(result: &Value) -> String {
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

/// Calls of the last assistant step that have no answer step yet.
fn pending_calls(steps: &[(String, Value)]) -> Vec<Call> {
    let Some(at) = steps.iter().rposition(|(kind, _)| kind == "assistant") else {
        return Vec::new();
    };
    let answered: Vec<&str> = steps[at + 1..]
        .iter()
        .filter(|(kind, _)| {
            matches!(
                kind.as_str(),
                "tool_result" | "tool_error" | "rejected" | "repeat" | "memory"
            )
        })
        .filter_map(|(_, payload)| payload["call_id"].as_str())
        .collect();
    steps[at].1["tool_calls"]
        .as_array()
        .map(|calls| {
            calls
                .iter()
                .filter_map(|c| {
                    let id = c["id"].as_str()?;
                    Some(Call {
                        id: id.to_string(),
                        name: c["name"].as_str().unwrap_or_default().to_string(),
                        arguments: c["arguments"].as_str().unwrap_or_default().to_string(),
                    })
                })
                .filter(|call| !answered.contains(&call.id.as_str()))
                .collect()
        })
        .unwrap_or_default()
}

fn sources_of(toolset: &[ToolSpec]) -> Vec<String> {
    let mut sources: Vec<String> = toolset
        .iter()
        .filter(|s| !s.source.is_empty())
        .map(|s| s.source.clone())
        .collect();
    sources.sort();
    sources.dedup();
    sources
}

/// Selectors whose evidence is flagged `via_unverified`: aliases still `proposed`, and every alias
/// of an entity at either end of a `proposed` relation.
// ponytail: both endpoints over-mark slightly (the cap is 60, not a refusal). Narrow it to the
// "reached" side if real cases show noise.
fn unverified_selectors(aliases: &[map::Alias], relations: &[relations::Relation]) -> Vec<String> {
    let endpoints: HashSet<(&str, &str)> = relations
        .iter()
        .filter(|r| r.status == "proposed")
        .flat_map(|r| {
            [
                (r.from_name.as_str(), r.from_kind.as_str()),
                (r.to_name.as_str(), r.to_kind.as_str()),
            ]
        })
        .collect();
    let mut selectors: Vec<String> = aliases
        .iter()
        .filter(|a| {
            a.status == "proposed" || endpoints.contains(&(a.entity.as_str(), a.kind.as_str()))
        })
        .map(|a| a.selector.clone())
        .collect();
    selectors.sort();
    selectors.dedup();
    selectors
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
    fn search_is_literal_not_regex() {
        let raw = "a1b\naXXb\na.*b";
        let out = search_page(raw, Some("a.*b"), 0, 1, 30, 3000);
        assert!(out.contains("1 matching lines of 3"), "{out}");
        assert!(out.ends_with("\n3: a.*b"), "{out}");
    }

    #[test]
    fn search_pretty_prints_json() {
        let out = search_page(r#"{"a":{"b":"needle"}}"#, Some("needle"), 0, 1, 30, 3000);
        assert!(out.contains("1 matching lines of 5"), "{out}");
        assert!(out.ends_with("\n3:     \"b\": \"needle\""), "{out}");
    }

    #[test]
    fn search_pretty_prints_json_after_prose() {
        let raw = "Found 2 indices:\n[{\"index\":\"app-a\"},{\"index\":\"app-b\"}]";
        let out = search_page(raw, Some("app-b"), 0, 1, 30, 3000);
        assert!(out.contains("1 matching lines of 8"), "{out}");
        assert!(out.ends_with("\"index\": \"app-b\""), "{out}");
    }

    #[test]
    fn search_pretty_prints_json_cut_at_capture() {
        let raw = r#"[{"index":"app-a"},{"index":"app-b"},{"ind"#;
        let out = search_page(raw, Some("app-b"), 0, 1, 30, 3000);
        assert!(out.ends_with("\"index\": \"app-b\""), "{out}");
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

    #[test]
    fn hostile_usage_figures_saturate() {
        assert_eq!(uncached_tokens(u64::MAX, 0, u64::MAX), u64::MAX);
        assert_eq!(uncached_tokens(10, 99, 5), 5);
        assert_eq!(
            Used {
                tokens: u64::MAX,
                ..Used::default()
            }
            .tokens
            .saturating_add(uncached_tokens(1, 0, 1)),
            u64::MAX
        );
    }
}

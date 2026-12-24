//! One agent run: ask the model, execute its tool calls, record every step, stop on budget.
//!
//! The step log is the source of truth. Each turn rebuilds the conversation from it, so a run
//! interrupted by a lost lease resumes exactly where it stopped. Tool output is hostile: it is
//! redacted before it is stored and capped before the model reads it. Neither
//! tool output nor error text is ever logged. Raw output is returned in full only by
//! `GET /api/evidence/{id}`; `evidence_search` pages (redacted, at most `search_max_chars`)
//! are stored in the run's `memory` steps and are visible to the same case audience.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

use futures_util::stream::{self, StreamExt, TryStreamExt};

use basile_domain::citations;
use basile_domain::memory::{
    ENTITY_MAX_CHARS, EntityKind, NOTE_MAX_CHARS, PROPOSE_MAX_ENTRIES, ProofEvidence,
    QUERY_MAX_CHARS, Refusal, RelationKind, SELECTOR_MAX_CHARS, Signal, check_entry, check_name,
    check_not_bare, check_note, check_proof, has_data, selector_used,
};
use basile_domain::plan::Plan;
use basile_domain::proposal::{LabelSuggestion, ProposalKind, RuleSuggestion};
use basile_domain::run::{Budget, RunStatus, Used};
use basile_domain::settings::Settings;
use basile_forensics::{SIMILAR_MIN, cap, cooccur, digest, redact, render_cooccur, similar};
use basile_store::cases::{self, NewEvidence};
use basile_store::map::{self, Forgot};
use basile_store::proposals::{self, NewProposal};
use basile_store::relations::{self, NewRelation, Recorded};
use basile_store::source_cache::{self, Cached};
use basile_store::{PgConnection, settings, usage, users};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::Precinct;
use crate::Write;
use crate::cache;
use crate::handover;
use crate::leads;
use crate::prompt::{self, BUDGET_NOTICE};
use crate::recipe::{self, Recipe};
use crate::toolset::{ToolKit, ToolSpec, memory_tools};

mod pipeline;

/// Stored tool output is capped at this many characters.
const RAW_MAX_CHARS: usize = 1_000_000;
/// A tool's error message handed back to the model is cut at this many characters.
const ERROR_MAX_CHARS: usize = 4_000;
/// The most the model reads of one result, whatever the context window.
const RESULT_MAX_CHARS: usize = 75_000;
/// Characters per token, on the low side: metrics and logs are dense.
const CHARS_PER_TOKEN: usize = 3;
/// Source calls of one model turn that run at the same time.
const PARALLEL_CALLS: usize = 10;
/// Seconds waited before each retry of a model call the gateway turned away.
const MODEL_RETRY_SECS: [u64; 3] = [2, 8, 30];
/// JSON whose compact form fits this many characters stays on one search line.
const SEARCH_FIT_CHARS: usize = 300;
/// One search line is cut at this many characters.
const SEARCH_LINE_CHARS: usize = 2_000;
/// Longest `evidence_search` query.
const SEARCH_QUERY_MAX_CHARS: usize = 128;
/// Archived cases a `memory_search` returns at most.
const ARCHIVE_HITS: i64 = 5;
const ARCHIVE_NOTE: &str = "Past cases of your team, closed and not checked against this incident; verify before relying on them.";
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

/// What the gateway got for one source call.
enum Outcome {
    /// Stored as evidence. `cached_at` is set when the answer came from the source cache, so
    /// no request reached the source.
    Stored {
        evidence_id: i64,
        raw: String,
        raw_chars: i64,
        truncated: bool,
        cached_at: Option<OffsetDateTime>,
    },
    /// No evidence. `by_source` is true when the source answered with `isError` (it refused the
    /// arguments), false when it could not be reached. `message` never holds source text other
    /// than what `tool_error_message` keeps.
    Failed { message: String, by_source: bool },
}

struct Ctx<'a> {
    p: &'a Precinct,
    kind: &'static str,
    run_id: Uuid,
    case_id: Uuid,
    /// The case's team; `None` for a discovery case, which has no archives.
    team_id: Option<Uuid>,
    actor: String,
    /// Who asked for the run; an OAuth source then uses their own connection when they have one.
    requested_by: Option<Uuid>,
    /// The system prompt of the case kind followed by the catalog of the run's source tools.
    system: String,
    /// The declaration's prompts, kept for the pipeline's plan call and synthesis.
    system_prompt: &'static str,
    pipeline: Option<crate::Pipeline>,
    /// Set once the run is in pipeline mode: the checked plan of its first round.
    plan: Option<Plan>,
    /// The native tool definitions, computed once so every request of the run sends the same bytes.
    tools: Value,
    tool_kit: ToolKit,
    writes: &'static [Write],
    toolset: Vec<ToolSpec>,
    /// Selectors of unverified map entries, read once when the run starts.
    unverified: Vec<String>,
    /// Steps of the case's earlier runs, replayed as messages ahead of this one's.
    history: Vec<Vec<(String, Value)>>,
    /// What the model reads for each evidence of the case; evidence never changes once stored.
    texts: BTreeMap<i64, EvidenceText>,
    /// Characters a request may hold; halved when the model refuses a request as too long.
    context_chars: usize,
    /// Results fetched ahead by [`Ctx::prefetch`], by call id.
    ready: HashMap<String, Outcome>,
    /// The earlier runs' questions and conclusions only, for the plan call.
    plan_history: Vec<Value>,

    /// Read once when the run starts, so an edit in the settings page never changes a run in flight.
    settings: Settings,
    /// Active Limier recipes, read once when the run starts like `settings`.
    recipes: Vec<Recipe>,
    budget: Budget,
    used: Used,
    base_seconds: u64,
    started: Instant,
}

/// Drive a run to a terminal state, then queue the run it hands over to, if any. Returns `Ok`
/// when the run ended or was already ended; an `Err` is an infrastructure failure after which the
/// job may be retried (the log resumes the run, and the hand-over is idempotent).
pub async fn execute(p: &Precinct, run_id: Uuid) -> anyhow::Result<()> {
    drive(p, run_id).await?;
    handover::after(p, run_id).await
}

async fn drive(p: &Precinct, run_id: Uuid) -> anyhow::Result<()> {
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
    let mut plan_history = Vec::new();
    for earlier in cases::runs_for_case(&mut conn, case_id).await? {
        if earlier.id.0 == run_id {
            break;
        }
        let steps = cases::steps_after(&mut conn, earlier.id.0, -1)
            .await?
            .into_iter()
            .map(|s| ((*s.kind).to_string(), s.payload.0))
            .collect::<Vec<_>>();
        plan_history.extend(prompt::earlier_exchange(&steps));
        history.push(steps);
    }
    let settings = settings::load(&mut conn).await?;
    let recipes = recipe::active(&basile_store::recipes::list(&mut conn).await?);
    let declaration = p
        .declaration(run.component.as_deref().unwrap_or(&case.kind))
        .ok_or_else(|| anyhow::anyhow!("no component for run"))?;
    let toolset: Vec<ToolSpec> = serde_json::from_value(run.toolset.0.clone())?;
    let sources = sources_of(&toolset);
    let unverified = unverified_selectors(
        &map::usable(&mut conn, &sources).await?,
        &relations::usable(&mut conn).await?,
    );
    drop(conn);

    let (native, listed) = prompt::split(&toolset);
    let catalog = prompt::catalog(&listed);
    let system = if catalog.is_empty() {
        declaration.system_prompt.to_string()
    } else {
        format!("{}\n\n{catalog}", declaration.system_prompt)
    };
    let tools = prompt::tools_json(&native);
    let used: Used = serde_json::from_value(run.used.0.clone())?;
    let mut ctx = Ctx {
        kind: declaration.kind,
        team_id: case.team_id.as_ref().map(|t| t.0),
        p,
        run_id,
        case_id,
        actor,
        requested_by: run.requested_by.as_ref().map(|u| u.0),
        system,
        system_prompt: declaration.system_prompt,
        pipeline: declaration.pipeline,
        plan: None,
        tools,
        tool_kit: declaration.tool_kit,
        writes: declaration.writes,
        toolset,
        unverified,
        history,
        plan_history,
        texts: BTreeMap::new(),
        context_chars: settings.context_tokens * CHARS_PER_TOKEN,
        ready: HashMap::new(),
        settings,
        recipes,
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
        if self.set(status, conclusion, unsupported, error).await? {
            let labels = [("kind", self.kind), ("status", status.as_str())];
            metrics::counter!("basile_runs_total", &labels).increment(1);
            metrics::histogram!("basile_run_duration_seconds", "kind" => self.kind)
                .record(self.started.elapsed().as_secs_f64());
        }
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
        if let Some(done) = self.prepare().await? {
            return done;
        }
        loop {
            if self.cancelled().await? {
                return self.finish(RunStatus::Cancelled, None, None, None).await;
            }

            let steps = self.steps().await?;
            if let Some((_, payload)) = steps.last().filter(|(kind, _)| kind == "conclusion") {
                return self.resume_concluded(payload).await;
            }
            let pending = pending_calls(&steps);
            if !pending.is_empty() {
                self.prefetch(&pending).await?;
                for call in pending {
                    if self.cancelled().await? {
                        break;
                    }
                    self.handle_call(call).await?;
                }
                continue;
            }

            self.used.seconds = self.base_seconds + self.started.elapsed().as_secs();
            // Refused calls and memory calls are not charged, so turns are bounded too.
            let turns = steps.iter().filter(|(kind, _)| kind == "assistant").count();
            if self.budget.exhausted(&self.used)
                || turns > self.budget.max_tool_calls as usize * 2 + 10
            {
                return self.wrap_up(&steps).await;
            }
            // A warning that arrives after the last source call cannot change the reply.
            if self.plan.is_none()
                && self.budget.max_tool_calls > prompt::LAST_CALLS
                && self
                    .budget
                    .max_tool_calls
                    .saturating_sub(self.used.tool_calls)
                    <= prompt::LAST_CALLS
                && !steps.iter().any(|(kind, payload)| {
                    kind == "notice" && payload["text"] == prompt::LAST_CALLS_NOTICE
                })
            {
                self.step("notice", json!({ "text": prompt::LAST_CALLS_NOTICE }))
                    .await?;
                continue;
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
    async fn resume_concluded(&self, conclusion: &Value) -> anyhow::Result<()> {
        let unsupported: Vec<i64> =
            serde_json::from_value(conclusion["unsupported"].clone()).unwrap_or_default();
        self.finish(
            RunStatus::Succeeded,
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
        let completion = match self.chat(&llm, steps, self.tools.clone()).await? {
            Ok(completion) => completion,
            Err(error) => {
                self.log_model_error(&error);
                return Ok(Some(self.fail("model_error").await));
            }
        };
        self.record(&completion, llm.model()).await?;

        let calls = Self::calls_of(&completion);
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
        if !self.is_closing(steps, &completion.content, &calls) {
            return Ok(None);
        }
        // A report that only files its leads and memory needs no extra turn to read them back. A
        // refused write does not reopen the turn: the model answers it with "see the report
        // above", and that reply would replace the report; the refusal stays in the steps.
        for call in calls {
            self.handle_call(call).await?;
        }
        let steps = self.steps().await?;
        self.conclude(&steps, &completion.content, was_cut(&completion))
            .await
    }

    /// An internal write (lead, memory): it touches only the run's own store.
    fn is_internal_write(&self, call: &Call) -> bool {
        self.toolset
            .iter()
            .find(|s| s.name == call.name)
            .is_some_and(|s| s.source.is_empty() && write_of(s).is_some())
    }

    fn calls_of(completion: &basile_connectors::llm::Completion) -> Vec<Call> {
        completion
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
            .collect()
    }

    /// A final report sent together with internal writes only.
    /// A report is told apart from a preamble by its `## ` headings; in a chat turn a cited answer counts.
    fn is_closing(&self, steps: &[(String, Value)], content: &str, calls: &[Call]) -> bool {
        (content.lines().any(|l| l.starts_with("## "))
            || (pipeline::chat(steps) && !citations::parse(content).is_empty()))
            && calls.iter().all(|c| self.is_internal_write(c))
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

    /// One model call on `steps`. A gateway that is busy is asked again after a pause, and a
    /// request the model refuses is rebuilt with half the context, in case it was too long. The
    /// outer error is an infrastructure failure, the inner one the model's.
    async fn chat(
        &mut self,
        llm: &basile_connectors::llm::Llm,
        steps: &[(String, Value)],
        tools: Value,
    ) -> anyhow::Result<anyhow::Result<basile_connectors::llm::Completion>> {
        let mut pauses = MODEL_RETRY_SECS.into_iter();
        loop {
            let messages = self
                .request_messages(steps, tools.to_string().len())
                .await?;
            let error = match llm.chat(&self.system, messages, tools.clone(), None).await {
                Ok(completion) => return Ok(Ok(completion)),
                Err(error) => error,
            };
            let text = error.to_string();
            let status = |codes: &[&str]| {
                codes
                    .iter()
                    .any(|code| text.contains(&format!("LLM HTTP {code}")))
            };
            let Some(pause) = pauses.next() else {
                return Ok(Err(error));
            };
            if status(&["400", "413"]) {
                self.context_chars /= 2;
            } else if status(&["429", "502", "503", "504"]) {
                self.log_model_error(&error);
                tokio::time::sleep(std::time::Duration::from_secs(pause)).await;
            } else {
                return Ok(Err(error));
            }
        }
    }

    /// The earlier turns followed by this run's steps, old results folded to fit the context.
    async fn request_messages(
        &mut self,
        steps: &[(String, Value)],
        tools_chars: usize,
    ) -> anyhow::Result<Vec<Value>> {
        let seen = self.texts.keys().next_back().copied().unwrap_or(0);
        let mut conn = self.conn().await?;
        let new = cases::evidence_after(&mut conn, self.case_id, seen).await?;
        drop(conn);
        let result_max =
            (self.settings.context_tokens * CHARS_PER_TOKEN * 15 / 100).min(RESULT_MAX_CHARS);
        for e in new {
            let id = e.id.0.unwrap_or_default();
            self.texts.insert(id, EvidenceText::new(id, &e, result_max));
        }
        let limit = self
            .context_chars
            .saturating_sub(self.system.len() + tools_chars);
        let folded = prompt::folded(
            self.history.iter().flatten().chain(steps),
            |id| {
                self.texts
                    .get(&id)
                    .map_or((0, 0), |t| (t.full.len(), t.digest.len()))
            },
            limit,
        );
        let compact: HashMap<i64, String> = self
            .texts
            .iter()
            .map(|(id, t)| {
                let text = if folded.contains(id) {
                    &t.digest
                } else {
                    &t.full
                };
                (*id, text.clone())
            })
            .collect();
        let mut messages: Vec<Value> = self
            .history
            .iter()
            .flat_map(|steps| prompt::earlier_turn(steps, &compact))
            .collect();
        messages.extend(prompt::messages(steps, &compact));
        Ok(messages)
    }

    /// Run the read calls of one model turn at the same time. Each result waits in `ready` for
    /// `handle_resolved`, which still checks, charges and records the calls one by one in order.
    async fn prefetch(&mut self, pending: &[Call]) -> anyhow::Result<()> {
        if self.plan.is_some() || pending.len() < 2 {
            return Ok(());
        }
        let left = self
            .budget
            .max_tool_calls
            .saturating_sub(self.used.tool_calls) as usize;
        let mut batch: Vec<(String, ToolSpec, Value)> = Vec::new();
        for call in pending {
            let Some(spec) = self
                .toolset
                .iter()
                .find(|s| s.name == call.name && s.read && !s.source.is_empty())
                .cloned()
            else {
                continue;
            };
            let Some(arguments) = arguments_of(call) else {
                continue;
            };
            let twin = batch
                .iter()
                .any(|(id, s, a)| *id == call.id || (s.name == spec.name && *a == arguments));
            if !twin && batch.len() < left && self.refusal(&spec).is_none() {
                batch.push((call.id.clone(), spec, arguments));
            }
        }
        let this = &*self;
        let fetched: Vec<(String, Option<Outcome>)> = stream::iter(batch)
            .map(|(id, spec, arguments)| async move {
                if this.collected(&spec, &arguments).await?.is_some() {
                    return Ok((id, None));
                }
                let outcome = this.gateway(&spec, &arguments).await?;
                anyhow::Ok((id, Some(outcome)))
            })
            .buffered(PARALLEL_CALLS)
            .try_collect()
            .await?;
        self.ready = fetched
            .into_iter()
            .filter_map(|(id, outcome)| Some((id, outcome?)))
            .collect();
        Ok(())
    }

    /// The evidence this run already holds for the same call.
    async fn collected(&self, spec: &ToolSpec, arguments: &Value) -> anyhow::Result<Option<i64>> {
        let mut conn = self.conn().await?;
        Ok(cases::repeated_call(
            &mut conn,
            self.case_id,
            self.run_id,
            &spec.source,
            &spec.tool,
            arguments,
        )
        .await?)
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
        // No retry on a bad citation: the reply replaced the whole report with a partial fix.
        // The ids are recorded and the UI flags them.
        let text = self.with_confidence(steps, text).await?;
        self.step(
            "conclusion",
            json!({ "text": text, "unsupported": unsupported }),
        )
        .await?;
        self.finish(RunStatus::Succeeded, Some(&text), Some(&unsupported), None)
            .await?;
        Ok(Some(Ok(())))
    }

    /// The model text with the platform confidence of the best live lead placed by [`place_confidence`],
    /// then the data cutoff from the last question step when one exists.
    async fn with_confidence(
        &self,
        steps: &[(String, Value)],
        text: &str,
    ) -> anyhow::Result<String> {
        let mut conn = self.conn().await?;
        let mut text = match leads::conclusion_confidence(&mut conn, self.case_id).await? {
            Some(confidence) => place_confidence(text, &confidence),
            None => text.to_string(),
        };
        if let Some((_, payload)) = steps.iter().rev().find(|(kind, _)| kind == "question")
            && let Some(cutoff) = prompt::data_cutoff(payload)
        {
            text.push_str("\n\n");
            text.push_str(&cutoff);
        }
        Ok(text)
    }

    async fn unsupported(&self, text: &str) -> anyhow::Result<Vec<i64>> {
        let mut conn = self.conn().await?;
        let admitted = cases::admitted_ids(&mut conn, self.case_id).await?;
        Ok(citations::invalid(&citations::parse(text), &admitted))
    }

    /// Out of budget: one last model call for a partial answer. It keeps the tool definitions so the
    /// request prefix stays byte-identical for the prompt cache; any source call in the reply is
    /// ignored; its lead and memory writes are run.
    async fn wrap_up(&mut self, steps: &[(String, Value)]) -> anyhow::Result<()> {
        let noticed = steps
            .last()
            .is_some_and(|(kind, payload)| kind == "notice" && payload["text"] == BUDGET_NOTICE);
        if !noticed {
            self.step("notice", json!({ "text": BUDGET_NOTICE }))
                .await?;
        }
        let mut answer = None;
        // A reply holding only lead and memory writes has not answered yet: once those writes are
        // run, one more call, without tools, leaves the model nothing to do but answer.
        for attempt in 0..2 {
            let tools = if attempt == 0 {
                self.tools.clone()
            } else {
                json!([])
            };
            let Some(llm) = self.p.llm.clone() else {
                break;
            };
            let steps = self.steps().await?;
            let completion = match self.chat(&llm, &steps, tools).await? {
                Ok(completion) => completion,
                Err(error) => {
                    self.log_model_error(&error);
                    return self.fail("model_error").await;
                }
            };
            self.record(&completion, llm.model()).await?;
            let kept: Vec<Call> = Self::calls_of(&completion)
                .into_iter()
                .filter(|c| self.is_internal_write(c))
                .collect();
            let wrote = !kept.is_empty();
            if wrote {
                let listed: Vec<Value> = kept
                    .iter()
                    .map(|c| json!({ "id": c.id, "name": c.name, "arguments": c.arguments }))
                    .collect();
                self.step(
                    "assistant",
                    json!({ "content": completion.content, "tool_calls": listed }),
                )
                .await?;
                for call in kept {
                    self.handle_call(call).await?;
                }
            }
            let mut text = completion.content.clone();
            if was_cut(&completion) && !text.trim().is_empty() {
                text.push_str(CUT_MARK);
            }
            let answered = !text.trim().is_empty();
            answer = Some(text);
            if answered || !wrote {
                break;
            }
        }
        let Some(text) = answer.filter(|t| !t.trim().is_empty()) else {
            return self
                .finish(RunStatus::BudgetExhausted, None, None, None)
                .await;
        };
        let unsupported = self.unsupported(&text).await?;
        // Confidence is judged against the steps the reply's own writes left behind.
        let steps = self.steps().await?;
        let text = self.with_confidence(&steps, &text).await?;
        self.step(
            "conclusion",
            json!({ "text": text, "unsupported": unsupported }),
        )
        .await?;
        // An answer was written, its `Limits` section says what the budget left unchecked: the
        // turn succeeded. BudgetExhausted is kept for a turn that ends without an answer.
        self.finish(RunStatus::Succeeded, Some(&text), Some(&unsupported), None)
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

    /// Why a call of `spec` is refused, if it is. The stored toolset snapshot is not trusted
    /// alone: the kit and the declared writes are checked again, then the budget.
    fn refusal(&mut self, spec: &ToolSpec) -> Option<&'static str> {
        if spec.source.is_empty()
            && !memory_tools(self.tool_kit)
                .iter()
                .any(|t| t.name == spec.name)
        {
            return Some("tool not in this component's kit");
        }
        if write_of(spec).is_some_and(|w| !self.writes.contains(&w)) {
            return Some("write not allowed for this component");
        }
        self.used.seconds = self.base_seconds + self.started.elapsed().as_secs();
        // A spent budget stops source calls only: an internal write reads and writes the run's own store.
        if !spec.source.is_empty()
            && (self.used.tool_calls >= self.budget.max_tool_calls
                || self.used.seconds >= self.budget.max_seconds)
        {
            return Some("budget reached");
        }
        None
    }

    /// A meta tool call is answered here (`mcp_tools`) or rewritten into the direct source call it
    /// names (`mcp_call`); any other call passes through. The rewritten name then meets the
    /// snapshot lookup of `handle_call` like a direct call, so no tool outside the run's snapshot
    /// is reachable this way.
    async fn resolve_meta(&mut self, call: Call) -> anyhow::Result<Option<Call>> {
        if call.name != prompt::MCP_TOOLS && call.name != prompt::MCP_CALL {
            return Ok(Some(call));
        }
        let args = if call.arguments.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str::<Value>(&call.arguments).unwrap_or(Value::Null)
        };
        if call.name == prompt::MCP_TOOLS && args.is_object() {
            let text = self.tool_schemas(&args);
            self.step(
                "memory",
                json!({ "call_id": call.id, "name": call.name, "text": text }),
            )
            .await?;
            return Ok(None);
        }
        let server = args["server"].as_str().unwrap_or_default();
        let tool = args["tool"].as_str().unwrap_or_default();
        let arguments = match &args["arguments"] {
            Value::Null => Some(json!({})),
            inner @ Value::Object(_) => Some(inner.clone()),
            _ => None,
        };
        match arguments {
            Some(arguments) if !server.is_empty() && !tool.is_empty() => Ok(Some(Call {
                id: call.id,
                // The function name when the tool exists: it can differ from the plain form.
                name: self
                    .toolset
                    .iter()
                    .find(|s| s.source == server && s.tool == tool)
                    .map_or_else(|| format!("{server}__{tool}"), |s| s.name.clone()),
                arguments: arguments.to_string(),
            })),
            _ => {
                self.step(
                    "tool_error",
                    json!({ "call_id": call.id, "name": call.name, "message": "invalid arguments" }),
                )
                .await?;
                Ok(None)
            }
        }
    }

    /// The answer to an `mcp_tools` call; see [`prompt::mcp_tools_answer`].
    fn tool_schemas(&self, args: &Value) -> String {
        prompt::mcp_tools_answer(&self.toolset, args)
    }

    async fn handle_call(&mut self, call: Call) -> anyhow::Result<()> {
        if self.plan.is_some() {
            return self.pipeline_call(call).await;
        }
        let Some(call) = self.resolve_meta(call).await? else {
            return Ok(());
        };
        self.handle_resolved(call).await
    }

    async fn handle_resolved(&mut self, call: Call) -> anyhow::Result<()> {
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
        // A result already fetched by `prefetch` passed this check before it was.
        if !self.ready.contains_key(&call.id)
            && let Some(reason) = self.refusal(&spec)
        {
            let (kind, payload) = answer("rejected", "reason", reason);
            return self.step(kind, payload).await;
        }
        let Some(arguments) = arguments_of(&call) else {
            let (kind, payload) = answer("tool_error", "message", "invalid arguments");
            return self.step(kind, payload).await;
        };

        if spec.source.is_empty() {
            return self.handle_memory(&call, &spec, &arguments).await;
        }

        let outcome = match self.ready.remove(&call.id) {
            Some(outcome) => outcome,
            None => {
                if let Some(id) = self.collected(&spec, &arguments).await? {
                    return self.already_collected(&call, id).await;
                }
                self.gateway(&spec, &arguments).await?
            }
        };
        match outcome {
            Outcome::Stored {
                evidence_id,
                raw,
                raw_chars,
                truncated,
                cached_at,
            } => {
                if cached_at.is_none() {
                    self.used.tool_calls += 1;
                }
                let hints = if self.tool_kit == ToolKit::Discovery {
                    render_cooccur(&cooccur(&raw))
                } else {
                    String::new()
                };
                let mut payload = json!({
                    "call_id": call.id,
                    "name": call.name,
                    "evidence_id": evidence_id,
                    "raw_chars": raw_chars,
                    "truncated": truncated,
                });
                if let Some(at) = cached_at {
                    payload["cached_at"] = json!(at.format(&Rfc3339).unwrap_or_default());
                }
                if !hints.is_empty() {
                    payload["cooccur"] = json!(hints);
                }
                self.step("tool_result", payload).await
            }
            Outcome::Failed { message, by_source } => {
                // A call the source refused fetched nothing: it is not charged to the tool-call budget,
                // which would otherwise be spent on guessed parameters; tokens and wall time still
                // bound a retry loop. The schema lets the model fix its arguments in one try.
                if !by_source {
                    self.used.tool_calls += 1;
                }
                let message = if by_source {
                    format!(
                        "{message} Input schema of {}: {}",
                        spec.tool, spec.input_schema
                    )
                } else {
                    message
                };
                let payload = json!({
                    "call_id": call.id,
                    "name": call.name,
                    "message": message,
                    "source": spec.source,
                });
                self.step("tool_error", payload).await
            }
        }
    }

    /// Point a repeated call at its evidence. A crash can leave evidence stored without its
    /// `tool_result` step: the model has never read it, so it gets the result itself.
    async fn already_collected(&mut self, call: &Call, id: i64) -> anyhow::Result<()> {
        let shown = self
            .steps()
            .await?
            .iter()
            .any(|(kind, p)| kind == "tool_result" && p["evidence_id"] == id);
        let kind = if shown { "repeat" } else { "tool_result" };
        self.step(
            kind,
            json!({ "call_id": call.id, "name": call.name, "evidence_id": id }),
        )
        .await
    }

    /// One source call through the cache, the source and the evidence store. The caller has
    /// already checked the toolset snapshot and `refusal`, and counts the request itself.
    /// A timestamp argument later than now is sent as now.
    async fn gateway(&self, spec: &ToolSpec, arguments: &Value) -> anyhow::Result<Outcome> {
        let arguments = &clamp_future(arguments, OffsetDateTime::now_utc());
        let server = self
            .p
            .mcp
            .snapshot()
            .iter()
            .find(|s| s.id == spec.source)
            .map(|s| s.for_requester(self.requested_by));
        // An answer through a person's own OAuth connection carries their rights: it is cached
        // for them only.
        let cache_source = match (&server, self.requested_by) {
            (Some(server), Some(user)) if server.is_oauth() => format!("{}@{user}", spec.source),
            _ => spec.source.clone(),
        };
        let cache_key = spec.read.then(|| {
            cache::key(
                &cache_source,
                &spec.tool,
                arguments,
                OffsetDateTime::now_utc(),
            )
        });
        if let Some((key, _)) = &cache_key
            && let Some(hit) = self.cached(key, &spec.source).await
        {
            let at = hit.fetched_at;
            let evidence_id = self.store_evidence(spec, arguments.clone(), &hit).await?;
            return Ok(Outcome::Stored {
                evidence_id,
                raw: hit.raw,
                raw_chars: hit.raw_chars,
                truncated: hit.truncated,
                cached_at: Some(at),
            });
        }

        let args = arguments.as_object().cloned().unwrap_or_default();
        let outcome = match &server {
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
                self.count_use(&spec.source, arguments, false).await;
                return Ok(Outcome::Failed {
                    message: message.to_string(),
                    by_source: false,
                });
            }
        };
        if result["isError"].as_bool().unwrap_or(false) {
            self.count_use(&spec.source, arguments, false).await;
            return Ok(Outcome::Failed {
                message: tool_error_message(&result),
                by_source: true,
            });
        }

        // Scrubbed before hashing so the stored hash matches the stored text.
        let stored = redact(&cases::scrub(&extract_text(&result)));
        self.count_answer(&spec.source, arguments, &stored).await;
        let raw_chars = i64::try_from(stored.chars().count()).unwrap_or(i64::MAX);
        let (raw, truncated) = cap(&stored, RAW_MAX_CHARS);
        let fetched = Cached {
            raw: raw.clone(),
            raw_chars,
            truncated,
            fetched_at: OffsetDateTime::now_utc(),
        };
        self.cache_put(cache_key.as_ref(), spec, &fetched).await;
        let evidence_id = self
            .store_evidence(spec, arguments.clone(), &fetched)
            .await?;
        Ok(Outcome::Stored {
            evidence_id,
            raw,
            raw_chars,
            truncated,
            cached_at: None,
        })
    }

    /// A cache failure is logged and read as a miss.
    async fn cached(&self, key: &str, source: &str) -> Option<Cached> {
        let found = async {
            let mut conn = self.conn().await?;
            anyhow::Ok(source_cache::get(&mut conn, key).await?)
        };
        found.await.unwrap_or_else(|_| {
            tracing::warn!(run = %self.run_id, source, "source cache unavailable");
            None
        })
    }

    /// Store an answer as evidence of this case.
    async fn store_evidence(
        &self,
        spec: &ToolSpec,
        arguments: Value,
        answer: &Cached,
    ) -> anyhow::Result<i64> {
        let via_unverified = self.unverified.iter().any(|s| selector_used(s, &arguments));
        let mut conn = self.conn().await?;
        let evidence_id = cases::add_evidence(
            &mut conn,
            NewEvidence {
                case_id: self.case_id,
                run_id: self.run_id,
                source: spec.source.clone(),
                tool: spec.tool.clone(),
                arguments,
                raw_sha256: format!("{:x}", Sha256::digest(answer.raw.as_bytes())),
                compact: digest(
                    &answer.raw,
                    answer.truncated,
                    self.settings.digest_max_chars,
                ),
                raw: answer.raw.clone(),
                raw_chars: answer.raw_chars,
                truncated: answer.truncated,
                admission: "admitted".to_string(),
                via_unverified,
            },
        )
        .await?;
        drop(conn);
        Ok(evidence_id)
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
            "propose_label" => self.propose_label(&mut conn, args, &sources).await,
            "propose_rule" => self.propose_rule(&mut conn, args).await,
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

        let archived = self.archived_hits(conn, &query).await?;
        let with_archives = |mut result: Value| {
            if !archived.is_empty() {
                result["archived_cases"] = Value::from(archived.clone());
                result["archived_note"] = Value::from(ARCHIVE_NOTE);
            }
            result
        };

        if !aliases.is_empty() || !notes.is_empty() {
            return Ok(with_archives(
                json!({ "aliases": aliases_json, "notes": notes_json }),
            ));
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

        Ok(with_archives(json!({
            "aliases": aliases_json,
            "notes": notes_json,
            "similar": lines,
        })))
    }

    /// Archived cases of the run's team matching `query`, the current case excluded.
    async fn archived_hits(
        &self,
        conn: &mut PgConnection,
        query: &str,
    ) -> anyhow::Result<Vec<Value>> {
        let Some(team) = self.team_id else {
            return Ok(Vec::new());
        };
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let hits = cases::search_archived(conn, &[team], query, None, None, ARCHIVE_HITS).await?;
        Ok(hits
            .into_iter()
            .filter(|hit| hit.id != self.case_id)
            .map(|hit| {
                json!({
                    "case_id": hit.id,
                    "question": hit.question,
                    "closed_at": hit.closed_at,
                    "retained_lead": hit.retained_lead,
                })
            })
            .collect())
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

    /// Record a pending label suggestion grounded in one admitted evidence row.
    async fn propose_label(
        &self,
        conn: &mut PgConnection,
        args: &Value,
        sources: &[String],
    ) -> anyhow::Result<Value> {
        let source = cases::scrub(str_arg(args, "source").trim());
        let target = redact(&cases::scrub(str_arg(args, "target").trim()));
        let key = cases::scrub(str_arg(args, "key").trim());
        let value = redact(&cases::scrub(str_arg(args, "value").trim()));
        let reason = redact(&cases::scrub(str_arg(args, "reason").trim()));
        let suggestion = LabelSuggestion {
            source,
            target,
            key,
            value,
            reason,
        };

        if let Err(refusal) = suggestion.check(sources) {
            return Ok(json!({ "refused": refusal.message() }));
        }

        let evidence_id = match self
            .cited_evidence(conn, args, Some(&suggestion.source), &suggestion.target)
            .await?
        {
            Ok(id) => id,
            Err(refusal) => return Ok(json!({ "refused": refusal })),
        };

        let fingerprint = suggestion.fingerprint();
        let payload = serde_json::to_value(&suggestion)?;
        let id = proposals::propose(
            conn,
            NewProposal {
                kind: ProposalKind::LabelSuggestion,
                team_id: self.team_id,
                case_id: Some(self.case_id),
                run_id: Some(self.run_id),
                fingerprint: &fingerprint,
                payload,
                justification: &[evidence_id],
            },
        )
        .await?;

        let Some(id) = id else {
            return Ok(json!({
                "refused": "this suggestion was already made, approved or rejected"
            }));
        };

        Ok(json!({
            "recorded": format!("proposal {id} recorded; a human decides it")
        }))
    }

    /// Record a pending alert-rule suggestion grounded in one admitted evidence row that names the rule.
    async fn propose_rule(&self, conn: &mut PgConnection, args: &Value) -> anyhow::Result<Value> {
        let alertname = cases::scrub(str_arg(args, "alertname").trim());
        let change = cases::scrub(str_arg(args, "change").trim());
        let suggestion = redact(&cases::scrub(str_arg(args, "suggestion").trim()));
        let reason = redact(&cases::scrub(str_arg(args, "reason").trim()));
        let suggestion = RuleSuggestion {
            alertname,
            change,
            suggestion,
            reason,
        };

        if let Err(refusal) = suggestion.check() {
            return Ok(json!({ "refused": refusal.message() }));
        }

        let evidence_id = match self
            .cited_evidence(conn, args, None, &suggestion.alertname)
            .await?
        {
            Ok(id) => id,
            Err(refusal) => return Ok(json!({ "refused": refusal })),
        };

        let fingerprint = suggestion.fingerprint();
        let payload = serde_json::to_value(&suggestion)?;
        let id = proposals::propose(
            conn,
            NewProposal {
                kind: ProposalKind::RuleSuggestion,
                team_id: self.team_id,
                case_id: Some(self.case_id),
                run_id: Some(self.run_id),
                fingerprint: &fingerprint,
                payload,
                justification: &[evidence_id],
            },
        )
        .await?;

        let Some(id) = id else {
            return Ok(json!({
                "refused": "this suggestion was already made, approved or rejected"
            }));
        };

        Ok(json!({
            "recorded": format!("proposal {id} recorded; a human decides it")
        }))
    }

    /// Validate that the cited evidence is admitted, in this case, from `source` when given,
    /// and contains `needle`.
    async fn cited_evidence(
        &self,
        conn: &mut PgConnection,
        args: &Value,
        source: Option<&str>,
        needle: &str,
    ) -> anyhow::Result<Result<i64, String>> {
        let Some(evidence_id) = args["evidence_id"].as_i64() else {
            return Ok(Err("evidence not found in this case".into()));
        };

        let Some(evidence) = cases::get_evidence(conn, evidence_id).await? else {
            return Ok(Err("evidence not found in this case".into()));
        };

        if evidence.case_id.0 != self.case_id {
            return Ok(Err("evidence not found in this case".into()));
        }

        if evidence.admission.to_string() != "admitted" {
            return Ok(Err(format!("E-{evidence_id} was rejected by a human")));
        }

        if source.is_some_and(|source| evidence.source.to_string() != source) {
            return Ok(Err("the evidence comes from another source".into()));
        }

        if !evidence
            .raw
            .0
            .to_ascii_lowercase()
            .contains(&needle.to_ascii_lowercase())
        {
            return Ok(Err("the evidence does not mention it".into()));
        }

        Ok(Ok(evidence_id))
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
        check_not_bare(&entity, &selector).map_err(Refusal::message)?;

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
            return Err(Refusal::EntityName.message());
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

/// One page of the lines of `raw` that contain `query` (all lines when absent), numbered from 1.
/// JSON, even after a line of prose or cut at capture, is laid out for line search first so a
/// one-line answer still has lines. The query is a literal, never compiled; the result stays within `max` characters,
/// header included.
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

const STORE_FAILED: &str = "The map is unavailable right now.";

fn str_arg<'a>(args: &'a Value, key: &str) -> &'a str {
    args[key].as_str().unwrap_or("")
}

/// Billable tokens of one call. The figures come from the provider, so the sum saturates
/// instead of overflowing.
fn uncached_tokens(prompt: u64, cached: u64, completion: u64) -> u64 {
    (prompt - cached.min(prompt)).saturating_add(completion)
}

/// The arguments of a call; `None` when the model did not write a JSON object.
fn arguments_of(call: &Call) -> Option<Value> {
    if call.arguments.trim().is_empty() {
        return Some(json!({}));
    }
    serde_json::from_str::<Value>(&call.arguments)
        .ok()
        .filter(Value::is_object)
}

/// What the model reads for one piece of evidence: the result itself, or its stored digest once
/// the conversation is too long. A result above the cap is its digest and its first characters.
struct EvidenceText {
    full: String,
    digest: String,
}

impl EvidenceText {
    fn new(id: i64, e: &cases::Evidence, max: usize) -> Self {
        let head = format!("Evidence E-{id} from {}/{}:\n", &*e.source, &*e.tool);
        let (start, cut) = cap(&e.raw.0, max);
        let full = if cut {
            format!(
                "{head}{}\nThe first {max} of {} raw characters follow; read the others with evidence_search.\n{start}",
                e.compact.0, e.raw_chars.0
            )
        } else {
            format!("{head}{start}")
        };
        Self {
            full,
            digest: format!("{head}{}", e.compact.0),
        }
    }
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
                "tool_result" | "tool_error" | "rejected" | "repeat" | "memory" | "brief"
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

/// The record kind a call of `spec` writes, if any. An internal tool not named here counts as a
/// learned-entry write, so a new one is refused until a component declares it.
fn write_of(spec: &ToolSpec) -> Option<Write> {
    if !spec.source.is_empty() {
        return Some(Write::Evidence);
    }
    match spec.tool.as_str() {
        "memory_search" | "evidence_search" => None,
        tool if leads::is_lead_tool(tool) => Some(Write::Lead),
        "propose_label" | "propose_rule" => Some(Write::Proposal),
        _ => Some(Write::Learned),
    }
}

/// The confidence goes at the end of the `## Retained lead` section, where the reader looks for
/// it; appended after the last section it reads as part of the commands block.
fn clamp_future(v: &Value, now: OffsetDateTime) -> Value {
    // ponytail: only RFC 3339 strings are recognised; epoch-second arguments pass through,
    // parse them too if a source takes epochs.
    match v {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, value)| (k.clone(), clamp_future(value, now)))
                .collect(),
        ),
        Value::Array(items) => {
            Value::Array(items.iter().map(|item| clamp_future(item, now)).collect())
        }
        Value::String(s) => {
            if let Ok(dt) = OffsetDateTime::parse(s, &Rfc3339)
                && dt > now
            {
                return Value::String(basile_domain::rfc3339_secs(now));
            }
            Value::String(s.clone())
        }
        other => other.clone(),
    }
}

fn place_confidence(text: &str, confidence: &str) -> String {
    let Some(heading) = text.match_indices("## ").map(|(at, _)| at).find(|&at| {
        (at == 0 || text[..at].ends_with('\n'))
            && text[at + 3..]
                .trim_start()
                .to_ascii_lowercase()
                .starts_with("retained lead")
    }) else {
        return format!("{text}\n\n{confidence}");
    };
    let body = heading + 3;
    let end = text[body..]
        .find("\n## ")
        .map_or(text.len(), |at| body + at);
    let section = text[..end].trim_end();
    format!("{section}\n\n{confidence}\n\n{}", text[end..].trim_start())
        .trim_end()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_future_rewrites_only_later_rfc3339_strings() {
        let now = OffsetDateTime::parse("2026-11-15T21:47:00Z", &Rfc3339).unwrap();
        let v = json!({
            "end": "2026-11-15T23:00:00Z",
            "start": "2026-11-15T20:00:00Z",
            "query": "pool",
            "n": 1,
            "items": ["pool", 1]
        });
        let out = clamp_future(&v, now);
        assert_eq!(out["end"], "2026-11-15T21:47:00Z");
        assert_eq!(out["start"], "2026-11-15T20:00:00Z");
        assert_eq!(out["query"], "pool");
        assert_eq!(out["n"], json!(1));
        assert_eq!(out["items"][0], "pool");
        assert_eq!(out["items"][1], json!(1));
    }

    #[test]
    fn clamp_future_uses_now_for_a_later_offset_timestamp() {
        let now = OffsetDateTime::parse("2026-11-15T21:47:00Z", &Rfc3339).unwrap();
        let v = json!({"end": "2026-11-15T23:30:00+01:00"});
        assert_eq!(clamp_future(&v, now)["end"], "2026-11-15T21:47:00Z");
    }

    #[test]
    fn confidence_lands_in_the_retained_lead_section() {
        let text = "## Summary\nA.\n\n## Retained lead\nL-1 x\n\n## Commands for a human to run\n```\nls\n```";
        assert_eq!(
            place_confidence(text, "L-1 x: confidence ~30%"),
            "## Summary\nA.\n\n## Retained lead\nL-1 x\n\nL-1 x: confidence ~30%\n\n## Commands for a human to run\n```\nls\n```"
        );
        assert_eq!(
            place_confidence("## Retained lead\nL-1 x\n", "c"),
            "## Retained lead\nL-1 x\n\nc"
        );
        assert_eq!(place_confidence("No sections.", "c"), "No sections.\n\nc");
    }

    #[test]
    fn write_of_maps_each_tool_to_its_record_kind() {
        let spec = |source: &str, tool: &str| ToolSpec {
            name: tool.into(),
            source: source.into(),
            tool: tool.into(),
            description: String::new(),
            input_schema: json!({}),
            read: false,
        };

        assert_eq!(write_of(&spec("s", "search")), Some(Write::Evidence));
        assert_eq!(write_of(&spec("", "evidence_search")), None);
        assert_eq!(write_of(&spec("", "memory_search")), None);
        assert_eq!(write_of(&spec("", "lead_open")), Some(Write::Lead));
        assert_eq!(write_of(&spec("", "memory_remember")), Some(Write::Learned));
        assert_eq!(write_of(&spec("", "memory_propose")), Some(Write::Learned));
        assert_eq!(write_of(&spec("", "propose_label")), Some(Write::Proposal));
        assert_eq!(write_of(&spec("", "memory_unknown")), Some(Write::Learned));
    }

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

//! The agent: a question, a model, the team's tools, and a loop until the model answers.
//!
//! The step log in the database is the source of truth. Every turn rebuilds the conversation from
//! it, so a run whose worker died resumes where it stopped. Tool output is hostile: it is redacted
//! before it is stored or shown to the model, and never logged.

pub mod conversation;
pub mod evidence;
pub mod offer;

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use basile_connectors::llm::{Completion, Llm};
use basile_connectors::mcp::Registry;
use basile_domain::citations;
use basile_domain::memory::has_data;
use basile_domain::run::{Budget, RunStatus, Used};
use basile_domain::settings::Settings;
use basile_forensics::{cap, redact};
use basile_store::cases::{self, NewEvidence};
use basile_store::{PgConnection, PgPool, settings, usage, users};
use futures_util::stream::{self, StreamExt};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use conversation::{Call, Step, arguments_of, calls_of, pending_calls};
use offer::ToolSpec;

/// Stored tool output is capped at this many characters.
const RAW_MAX_CHARS: usize = 1_000_000;
/// The most the model reads of one result at once, whatever its context window.
const RESULT_MAX_CHARS: usize = 75_000;
/// Characters per token, on the low side: metrics and logs are dense.
const CHARS_PER_TOKEN: usize = 3;
/// Read calls of one model turn that run at the same time.
const PARALLEL_CALLS: usize = 10;
/// Seconds waited before each retry of a model call the gateway turned away.
const MODEL_RETRY_SECS: [u64; 3] = [2, 8, 30];

const LIMIT_NOTICE: &str = "This run has reached its limit: no more source calls. Answer now from what you have collected, and say what you could not check.";
const EMPTY_NOTICE: &str = "Your answer was empty. Give a final answer, or call a tool.";
const CUT_NOTICE: &str =
    "Your answer was cut by the output limit. Write the complete final answer again, shorter.";
const CUT_MARK: &str = "\n\n_[Answer cut by the model output limit.]_";

/// What the agent needs from the application that hosts it.
pub struct Host<'a> {
    pub pool: &'a PgPool,
    pub llm: Option<Arc<Llm>>,
    pub mcp: &'a Registry,
}

/// The run reached a terminal state under us (cancelled, or finished by another worker); the loop
/// stops without treating it as a failure.
#[derive(Debug)]
struct RunEnded;

impl std::fmt::Display for RunEnded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("run already ended")
    }
}

impl std::error::Error for RunEnded {}

/// What the model reads for one stored result: all it may hold, and the short form used once the
/// conversation is too long.
struct Shown {
    full: String,
    short: String,
}

struct Run<'a> {
    host: Host<'a>,
    kind: &'static str,
    run_id: Uuid,
    case_id: Uuid,
    actor: String,
    /// Whose own connection an SSO source uses, when they have one.
    requested_by: Option<Uuid>,
    system: String,
    /// Computed once, so every request of the run sends the same bytes and hits the prompt cache.
    tools: Value,
    specs: Vec<ToolSpec>,
    /// Steps of the case's earlier runs, oldest first.
    history: Vec<Vec<Step>>,
    shown: BTreeMap<i64, Shown>,
    /// Characters a request may hold; halved when the model refuses a request as too long.
    context_chars: usize,
    settings: Settings,
    budget: Budget,
    used: Used,
    base_seconds: u64,
    started: Instant,
}

/// Drive a run to a terminal state with `system` as the agent's instructions. `Ok` when the run
/// ended or had already ended; an `Err` is an infrastructure failure after which the job may be
/// retried.
pub async fn execute(
    host: Host<'_>,
    kind: &'static str,
    system: &str,
    run_id: Uuid,
) -> anyhow::Result<()> {
    let mut conn = basile_store::acquire(host.pool).await?;
    let run = cases::get_run(&mut conn, run_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("run not found"))?;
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
    for earlier in cases::runs_for_case(&mut conn, case_id).await? {
        if earlier.id.0 == run_id {
            break;
        }
        history.push(load_steps(&mut conn, earlier.id.0).await?);
    }
    let settings = settings::load(&mut conn).await?;
    drop(conn);

    let mut specs: Vec<ToolSpec> = serde_json::from_value(run.toolset.0.clone())?;
    // A run queued before this engine also carries tools that reach no source.
    specs.retain(|spec| !spec.source.is_empty());
    let mut offered = specs.clone();
    // Without a source or an earlier turn there is no result to read.
    if !specs.is_empty() || !history.is_empty() {
        offered.push(evidence::spec());
    }
    let (native, listed) = offer::split(&offered);
    let catalog = offer::catalog(&listed);
    let used: Used = serde_json::from_value(run.used.0.clone())?;
    let mut run = Run {
        host,
        kind,
        run_id,
        case_id,
        actor,
        requested_by: run.requested_by.as_ref().map(|u| u.0),
        system: format!("{system}\n\n{catalog}").trim_end().to_string(),
        tools: offer::tools_json(&native),
        specs,
        history,
        shown: BTreeMap::new(),
        context_chars: settings.context_tokens * CHARS_PER_TOKEN,
        settings,
        budget: serde_json::from_value(run.budget.0.clone())?,
        base_seconds: used.seconds,
        used,
        started: Instant::now(),
    };
    match run.drive().await {
        Err(error) if error.is::<RunEnded>() => Ok(()),
        other => other,
    }
}

async fn load_steps(conn: &mut PgConnection, run_id: Uuid) -> anyhow::Result<Vec<Step>> {
    Ok(cases::steps_after(conn, run_id, -1)
        .await?
        .into_iter()
        .map(|s| ((*s.kind).to_string(), s.payload.0))
        .collect())
}

fn noticed(steps: &[Step], text: &str) -> bool {
    steps
        .iter()
        .any(|(kind, payload)| kind == "notice" && payload["text"] == text)
}

impl Run<'_> {
    async fn drive(&mut self) -> anyhow::Result<()> {
        if !self.set(RunStatus::Running, None, None, None).await? {
            return Ok(());
        }
        loop {
            if self.cancelled().await? {
                return self.finish(RunStatus::Cancelled, None, None, None).await;
            }
            let steps = {
                let mut conn = basile_store::acquire(self.host.pool).await?;
                load_steps(&mut conn, self.run_id).await?
            };
            // A crash after the conclusion step but before the run state: finish from the log.
            if let Some((_, said)) = steps.last().filter(|(kind, _)| kind == "conclusion") {
                let unsupported: Vec<i64> =
                    serde_json::from_value(said["unsupported"].clone()).unwrap_or_default();
                return self
                    .finish(
                        RunStatus::Succeeded,
                        said["text"].as_str(),
                        Some(&unsupported),
                        None,
                    )
                    .await;
            }
            let pending = pending_calls(&steps);
            if !pending.is_empty() {
                self.run_calls(pending, &steps).await?;
                continue;
            }
            self.used.seconds = self.base_seconds + self.started.elapsed().as_secs();
            // Reading stored evidence is not charged, so turns are bounded too.
            let turns = steps.iter().filter(|(kind, _)| kind == "assistant").count();
            let spent = self.budget.exhausted(&self.used)
                || turns > self.budget.max_tool_calls as usize * 2 + 10;
            if spent && !noticed(&steps, LIMIT_NOTICE) {
                self.step("notice", json!({ "text": LIMIT_NOTICE })).await?;
                continue;
            }
            if self.turn(&steps).await? {
                return Ok(());
            }
        }
    }

    /// One model turn; true when it ended the run.
    async fn turn(&mut self, steps: &[Step]) -> anyhow::Result<bool> {
        let Some(llm) = self.host.llm.clone() else {
            self.fail("llm_not_configured").await?;
            return Ok(true);
        };
        let completion = match self.chat(&llm, steps).await? {
            Ok(completion) => completion,
            Err(error) => {
                self.log_model_error(&error);
                self.fail("model_error").await?;
                return Ok(true);
            }
        };
        self.record(&completion, llm.model()).await?;
        let calls = calls_of(&completion);
        let limited = steps
            .iter()
            .rposition(|(kind, p)| kind == "notice" && p["text"] == LIMIT_NOTICE);
        // Past the limit, a text sent with more calls is the answer.
        let answers =
            calls.is_empty() || limited.is_some() && !completion.content.trim().is_empty();
        if answers {
            let cut = completion.finish_reason == "length";
            return self.conclude(steps, completion.content, cut).await;
        }
        if limited.is_some_and(|at| steps[at..].iter().any(|(kind, _)| kind == "assistant")) {
            self.finish(RunStatus::BudgetExhausted, None, None, None)
                .await?;
            return Ok(true);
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
        Ok(false)
    }

    /// Store the final answer; true when it ended the run. An empty or a cut answer is asked for
    /// again, once.
    async fn conclude(
        &mut self,
        steps: &[Step],
        mut text: String,
        cut: bool,
    ) -> anyhow::Result<bool> {
        let empty = text.trim().is_empty();
        let notice = if empty { EMPTY_NOTICE } else { CUT_NOTICE };
        if (empty || cut) && !noticed(steps, notice) {
            self.step("assistant", json!({ "content": text, "tool_calls": [] }))
                .await?;
            self.step("notice", json!({ "text": notice })).await?;
            return Ok(false);
        }
        if empty {
            self.fail("model_error").await?;
            return Ok(true);
        }
        if cut {
            text.push_str(CUT_MARK);
        }
        let unsupported = {
            let mut conn = basile_store::acquire(self.host.pool).await?;
            let admitted = cases::admitted_ids(&mut conn, self.case_id).await?;
            citations::invalid(&citations::parse(&text), &admitted)
        };
        self.step(
            "conclusion",
            json!({ "text": text, "unsupported": unsupported }),
        )
        .await?;
        self.finish(RunStatus::Succeeded, Some(&text), Some(&unsupported), None)
            .await?;
        Ok(true)
    }

    /// Run the calls of one model turn, reads at the same time, and record the answers in order.
    async fn run_calls(&mut self, calls: Vec<Call>, steps: &[Step]) -> anyhow::Result<()> {
        self.used.seconds = self.base_seconds + self.started.elapsed().as_secs();
        let spent = self.budget.exhausted(&self.used) || noticed(steps, LIMIT_NOTICE);
        let mut left = if spent {
            0
        } else {
            self.budget.max_tool_calls - self.used.tool_calls
        };
        let already_shown: HashSet<i64> = steps
            .iter()
            .filter(|(kind, _)| kind == "tool_result")
            .filter_map(|(_, p)| p["evidence_id"].as_i64())
            .collect();
        let mut at_once = PARALLEL_CALLS;
        let mut batch = Vec::with_capacity(calls.len());
        for call in calls {
            let args = arguments_of(&call);
            let target = args
                .as_ref()
                .and_then(|args| offer::target(&self.specs, &call.name, args))
                .map(|(spec, args)| (spec.clone(), args));
            let mut allowed = true;
            if let Some((spec, _)) = &target {
                allowed = left > 0;
                left = left.saturating_sub(1);
                self.used.tool_calls += u32::from(allowed);
                if !spec.read {
                    at_once = 1;
                }
            }
            batch.push((call, args, target, allowed));
        }
        let this = &*self;
        let shown = &already_shown;
        let mut answers = stream::iter(batch)
            .map(|(call, args, target, allowed)| async move {
                let (kind, mut payload) = match (args, target) {
                    (None, _) => ("tool_error", json!({ "message": "the arguments are not a JSON object" })),
                    (Some(_), Some(_)) if !allowed => (
                        "rejected",
                        json!({ "reason": "the run has reached its limit; answer with what you have" }),
                    ),
                    (Some(_), Some((spec, args))) => this.fetch(&spec, args, shown).await?,
                    (Some(args), None) => this.internal(&call.name, &args).await?,
                };
                payload["call_id"] = json!(call.id);
                payload["name"] = json!(call.name);
                anyhow::Ok((kind, payload))
            })
            .buffered(at_once);
        while let Some(answer) = answers.next().await {
            let (kind, payload) = answer?;
            self.step(kind, payload).await?;
            if self.cancelled().await? {
                break;
            }
        }
        Ok(())
    }

    /// A call that reaches no source: reading stored evidence, or the listed tools' schemas.
    async fn internal(&self, name: &str, args: &Value) -> anyhow::Result<(&'static str, Value)> {
        let text = match name {
            evidence::TOOL => {
                let mut conn = basile_store::acquire(self.host.pool).await?;
                evidence::search(&mut conn, self.case_id, args, &self.settings).await?
            }
            offer::MCP_TOOLS => offer::mcp_tools_answer(&self.specs, args),
            _ => return Ok(("rejected", json!({ "reason": "tool not available" }))),
        };
        Ok(("memory", json!({ "text": text })))
    }

    /// One call to a source, stored as evidence. A call this run already made points to what it
    /// returned; evidence stored just before a crash, which the model never read, is shown.
    async fn fetch(
        &self,
        spec: &ToolSpec,
        args: Value,
        shown: &HashSet<i64>,
    ) -> anyhow::Result<(&'static str, Value)> {
        let repeated = {
            let mut conn = basile_store::acquire(self.host.pool).await?;
            cases::repeated_call(
                &mut conn,
                self.case_id,
                self.run_id,
                &spec.source,
                &spec.tool,
                &args,
            )
            .await?
        };
        if let Some(id) = repeated {
            let kind = if shown.contains(&id) {
                "repeat"
            } else {
                "tool_result"
            };
            return Ok((kind, json!({ "evidence_id": id })));
        }
        let server = self
            .host
            .mcp
            .snapshot()
            .iter()
            .find(|s| s.id == spec.source)
            .map(|s| s.for_requester(self.requested_by));
        let called = match &server {
            Some(server) => {
                let args = args.as_object().cloned().unwrap_or_default();
                server.call_tool(&spec.tool, args).await
            }
            None => Err(anyhow::anyhow!("source {} is gone", spec.source)),
        };
        let failure = match &called {
            Err(error) => {
                tracing::warn!(run = %self.run_id, source = %spec.source, "tool call failed");
                Some(evidence::error_text(&format!("{error:#}")))
            }
            Ok(result) if result["isError"] == true => {
                Some(evidence::error_text(&evidence::extract_text(result)))
            }
            Ok(_) => None,
        };
        if let Some(message) = failure {
            return Ok((
                "tool_error",
                json!({ "message": message, "source": spec.source }),
            ));
        }
        let text = called
            .as_ref()
            .map(evidence::extract_text)
            .unwrap_or_default();
        // Scrubbed before hashing so the stored hash matches the stored text.
        let text = redact(&cases::scrub(&text));
        let raw_chars = i64::try_from(text.chars().count()).unwrap_or(i64::MAX);
        let (raw, truncated) = cap(&text, RAW_MAX_CHARS);
        let mut conn = basile_store::acquire(self.host.pool).await?;
        let id = cases::add_evidence(
            &mut conn,
            NewEvidence {
                case_id: self.case_id,
                run_id: self.run_id,
                source: spec.source.clone(),
                tool: spec.tool.clone(),
                arguments: args,
                raw_sha256: format!("{:x}", Sha256::digest(raw.as_bytes())),
                compact: cap(&raw, self.settings.digest_max_chars).0,
                raw,
                raw_chars,
                truncated,
                admission: "admitted".to_string(),
                via_unverified: false,
            },
        )
        .await?;
        Ok((
            "tool_result",
            json!({ "evidence_id": id, "raw_chars": raw_chars, "truncated": truncated }),
        ))
    }

    /// One model call. A gateway that is busy is asked again after a pause; a request it refuses
    /// is rebuilt with half the context, in case it was too long. The outer error is an
    /// infrastructure failure, the inner one the model's.
    async fn chat(
        &mut self,
        llm: &Llm,
        steps: &[Step],
    ) -> anyhow::Result<anyhow::Result<Completion>> {
        let mut pauses = MODEL_RETRY_SECS.into_iter();
        loop {
            let messages = self.messages(steps).await?;
            let error = match llm
                .chat(&self.system, messages, self.tools.clone(), None)
                .await
            {
                Ok(completion) => return Ok(Ok(completion)),
                Err(error) => error,
            };
            let text = error.to_string();
            let status = |codes: &[&str]| {
                codes
                    .iter()
                    .any(|code| text.contains(&format!("LLM HTTP {code}")))
            };
            match pauses.next() {
                Some(_) if status(&["400", "413"]) => self.context_chars /= 2,
                Some(pause) if status(&["429", "502", "503", "504"]) => {
                    self.log_model_error(&error);
                    tokio::time::sleep(Duration::from_secs(pause)).await;
                }
                _ => return Ok(Err(error)),
            }
        }
    }

    /// The case's earlier turns, then this run's steps; the oldest results are shortened when the
    /// whole does not fit the context.
    async fn messages(&mut self, steps: &[Step]) -> anyhow::Result<Vec<Value>> {
        let seen = self.shown.keys().next_back().copied().unwrap_or(0);
        let new = {
            let mut conn = basile_store::acquire(self.host.pool).await?;
            cases::evidence_after(&mut conn, self.case_id, seen).await?
        };
        let max = (self.settings.context_tokens * CHARS_PER_TOKEN * 15 / 100).min(RESULT_MAX_CHARS);
        for e in new {
            let id = e.id.0.unwrap_or_default();
            self.shown.insert(id, shown(id, &e, max));
        }
        let limit = self
            .context_chars
            .saturating_sub(self.system.len() + self.tools.to_string().len());
        let shortened = conversation::folded(
            self.history.iter().flatten().chain(steps),
            |id| {
                self.shown
                    .get(&id)
                    .map_or((0, 0), |s| (s.full.len(), s.short.len()))
            },
            limit,
        );
        let text = |id: i64| {
            self.shown.get(&id).map_or("", |s| {
                if shortened.contains(&id) {
                    &s.short
                } else {
                    &s.full
                }
            })
        };
        Ok(self
            .history
            .iter()
            .flat_map(|steps| conversation::earlier_turn(steps, &text))
            .chain(conversation::messages(steps, &text))
            .collect())
    }

    async fn cancelled(&self) -> anyhow::Result<bool> {
        let mut conn = basile_store::acquire(self.host.pool).await?;
        Ok(cases::get_run(&mut conn, self.run_id)
            .await?
            .is_some_and(|run| run.cancel_requested.0))
    }

    async fn step(&self, kind: &str, payload: Value) -> anyhow::Result<()> {
        let mut conn = basile_store::acquire(self.host.pool).await?;
        cases::append_step(&mut conn, self.run_id, kind, payload).await?;
        drop(conn);
        if self.set(RunStatus::Running, None, None, None).await? {
            Ok(())
        } else {
            Err(RunEnded.into())
        }
    }

    /// Persist status and usage; false when the run is already terminal.
    async fn set(
        &self,
        status: RunStatus,
        conclusion: Option<&str>,
        unsupported: Option<&[i64]>,
        error: Option<&str>,
    ) -> anyhow::Result<bool> {
        let mut conn = basile_store::acquire(self.host.pool).await?;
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

    /// Only the class of a model error is logged: its text can echo the prompt or the response.
    fn log_model_error(&self, error: &anyhow::Error) {
        let text = error.to_string();
        let status: String = text
            .split_once("LLM HTTP ")
            .map(|(_, rest)| rest.chars().take_while(char::is_ascii_digit).collect())
            .unwrap_or_default();
        let class = if !status.is_empty() {
            "http_status"
        } else if text.contains("did not answer") {
            "timeout"
        } else {
            "other"
        };
        tracing::warn!(run = %self.run_id, class, status, "model call failed");
    }

    async fn record(&mut self, completion: &Completion, model: &str) -> anyhow::Result<()> {
        self.used.tokens = self.used.tokens.saturating_add(uncached_tokens(
            completion.prompt_tokens,
            completion.cached_tokens,
            completion.completion_tokens,
        ));
        let to_i64 = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
        let mut conn = basile_store::acquire(self.host.pool).await?;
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
}

fn shown(id: i64, e: &cases::Evidence, max: usize) -> Shown {
    let head = format!("Evidence E-{id} from {}/{}:\n", &*e.source, &*e.tool);
    let (start, cut) = cap(&e.raw.0, max);
    let full = if cut {
        format!(
            "{head}{start}\n[Only the first {max} of {} characters are shown. Narrow the query, or read the rest with {}.]",
            e.raw_chars.0,
            evidence::TOOL
        )
    } else if has_data(&e.raw.0) {
        format!("{head}{start}")
    } else {
        format!(
            "{head}{start}\n[This query matched nothing. That says nothing yet about the system: check the names, the period, and the other places this source keeps data.]"
        )
    };
    Shown {
        full,
        short: format!(
            "{head}{}\n[Shortened to save room; read it again with {}.]",
            e.compact.0,
            evidence::TOOL
        ),
    }
}

/// Billable tokens of one call. The figures come from the provider, so the sum saturates
/// instead of overflowing.
pub fn uncached_tokens(prompt: u64, cached: u64, completion: u64) -> u64 {
    (prompt - cached.min(prompt)).saturating_add(completion)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_usage_figures_saturate() {
        assert_eq!(uncached_tokens(u64::MAX, 0, u64::MAX), u64::MAX);
        assert_eq!(uncached_tokens(10, 99, 5), 5);
    }
}

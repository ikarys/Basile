//! One agent run: ask the model, execute its tool calls, record every step, stop on budget.
//!
//! The step log is the source of truth. Each turn rebuilds the conversation from it, so a run
//! interrupted by a lost lease resumes exactly where it stopped. Tool output is hostile: it is
//! redacted before it is stored, capped, and only a compacted copy reaches the model. Neither
//! tool output nor error text is ever logged or put in a step payload.

use std::collections::HashMap;
use std::time::Instant;

use alert_sleuth_domain::citations;
use alert_sleuth_domain::run::{Budget, RunStatus, Used};
use alert_sleuth_forensics::{cap, compact, redact};
use alert_sleuth_store::cases::{self, NewEvidence};
use alert_sleuth_store::{PgConnection, usage, users};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::ToolSpec;
use super::prompt::{self, BUDGET_NOTICE};
use crate::AppState;

/// Stored tool output is capped at this many characters.
const RAW_MAX_CHARS: usize = 200_000;
/// What the model reads of one result.
const COMPACT_MAX_CHARS: usize = 4_000;
const CITATION_NOTICE: &str = "Your answer cites evidence that does not exist in this case:";
const EMPTY_NOTICE: &str = "Your answer was empty. Give a final answer, or call a tool.";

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
    state: &'a AppState,
    run_id: Uuid,
    case_id: Uuid,
    actor: String,
    toolset: Vec<ToolSpec>,
    /// Messages of the case's earlier runs, replayed as the model saw them.
    history: Vec<Value>,
    budget: Budget,
    used: Used,
    base_seconds: u64,
    started: Instant,
}

/// Drive a run to a terminal state. Returns `Ok` when the run ended or was already ended; an
/// `Err` is an infrastructure failure after which the job may be retried (the log resumes it).
pub async fn execute(state: &AppState, run_id: Uuid) -> anyhow::Result<()> {
    let mut conn = alert_sleuth_store::acquire(&state.pool).await?;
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
    drop(conn);

    let used: Used = serde_json::from_value(run.used.0.clone())?;
    let mut ctx = Ctx {
        state,
        run_id,
        case_id,
        actor,
        toolset: serde_json::from_value(run.toolset.0.clone())?,
        history,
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
        Ok(alert_sleuth_store::acquire(&self.state.pool).await?)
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
        self.used.steps += 1;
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
        let Some(llm) = self.state.llm.clone() else {
            return Ok(Some(self.fail("llm_not_configured").await));
        };
        let messages = self.request_messages(steps).await?;
        let tools = prompt::tools_json(&self.toolset);
        let completion = match llm.chat(prompt::SYSTEM, messages, tools).await {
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
            return self.conclude(steps, &completion.content).await;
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
        completion: &alert_sleuth_connectors::llm::Completion,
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
    ) -> anyhow::Result<Option<anyhow::Result<()>>> {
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
        self.step(
            "conclusion",
            json!({ "text": text, "unsupported": unsupported }),
        )
        .await?;
        self.finish(RunStatus::Succeeded, Some(text), Some(&unsupported), None)
            .await?;
        Ok(Some(Ok(())))
    }

    async fn unsupported(&self, text: &str) -> anyhow::Result<Vec<i64>> {
        let mut conn = self.conn().await?;
        let admitted = cases::admitted_ids(&mut conn, self.case_id).await?;
        Ok(citations::invalid(&citations::parse(text), &admitted))
    }

    /// Out of budget: one last model call without tools for a partial answer.
    async fn wrap_up(&mut self, steps: &[(String, Value)]) -> anyhow::Result<()> {
        let noticed = steps
            .last()
            .is_some_and(|(kind, payload)| kind == "notice" && payload["text"] == BUDGET_NOTICE);
        if !noticed {
            self.step("notice", json!({ "text": BUDGET_NOTICE }))
                .await?;
        }
        let steps = self.steps().await?;
        let answer = match self.state.llm.clone() {
            Some(llm) => {
                let messages = self.request_messages(&steps).await?;
                match llm.chat(prompt::SYSTEM, messages, json!([])).await {
                    Ok(completion) => {
                        self.record(&completion, llm.model()).await?;
                        Some(completion.content)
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
            || self.used.steps >= self.budget.max_steps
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

        self.used.tool_calls += 1;
        let args = arguments.as_object().cloned().unwrap_or_default();
        let outcome = match self.state.mcp.iter().find(|s| s.id == spec.source) {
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
                let (kind, payload) = answer("tool_error", "message", message);
                return self.step(kind, payload).await;
            }
        };
        if result["isError"].as_bool().unwrap_or(false) {
            let (kind, payload) = answer("tool_error", "message", "tool failed");
            return self.step(kind, payload).await;
        }

        // Scrubbed before hashing so the stored hash matches the stored text.
        let stored = redact(&cases::scrub(&extract_text(&result)));
        let raw_chars = i64::try_from(stored.chars().count()).unwrap_or(i64::MAX);
        let (raw, truncated) = cap(&stored, RAW_MAX_CHARS);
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
                compact: compact(&raw, COMPACT_MAX_CHARS),
                raw,
                raw_chars,
                truncated,
                admission: "admitted".to_string(),
            },
        )
        .await?;
        drop(conn);
        self.step(
            "tool_result",
            json!({
                "call_id": call.id,
                "name": call.name,
                "evidence_id": evidence_id,
                "raw_chars": raw_chars,
                "truncated": truncated,
            }),
        )
        .await
    }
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
                "tool_result" | "tool_error" | "rejected" | "repeat"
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

#[cfg(test)]
mod tests {
    use super::*;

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

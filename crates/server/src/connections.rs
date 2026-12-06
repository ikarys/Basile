//! Admin endpoints for platform connection health and usage.

use axum::extract::{Query, State};
use axum::response::Json;
use basile_connectors::llm::{Llm, extract_json};
use basile_connectors::mcp::{McpServer, McpTool};
use basile_domain::policy::{Action, Scope};
use basile_store::PgConnection;
use basile_store::audit::{self, AuditAction, NewAuditEvent, Outcome};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::{Duration, Instant};
use time::OffsetDateTime;

use crate::{
    AppState, ai,
    auth::CurrentUser,
    error::{ApiError, ApiResult},
};

#[derive(Serialize)]
pub(crate) struct LlmStatus {
    base_url: String,
    model: String,
    ok: bool,
    latency_ms: u64,
    models: Vec<String>,
    model_listed: bool,
    error: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct McpStatus {
    id: String,
    name: String,
    url: String,
    ok: bool,
    latency_ms: u64,
    tools: Vec<McpTool>,
    error: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct ConnectionsStatus {
    llm: Option<LlmStatus>,
    mcp: Vec<McpStatus>,
}

#[derive(Serialize)]
pub(crate) struct LlmTestResponse {
    ok: bool,
    reply: serde_json::Value,
    model: String,
    prompt_tokens: i64,
    completion_tokens: i64,
    latency_ms: u64,
}

#[derive(Deserialize)]
pub(crate) struct UsageQuery {
    days: Option<i64>,
}

#[derive(Serialize)]
pub(crate) struct UsageResponse {
    days: i64,
    #[serde(with = "time::serde::rfc3339")]
    since: OffsetDateTime,
    totals: Vec<basile_store::usage::UsageTotal>,
    prompt_tokens: i64,
    completion_tokens: i64,
    calls: i64,
}

/// Report LLM and MCP connection health.
pub(crate) async fn status(
    State(state): State<AppState>,
    user: CurrentUser,
) -> ApiResult<Json<ConnectionsStatus>> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;

    let checks: Vec<_> = state
        .mcp
        .snapshot()
        .iter()
        .cloned()
        .map(|server| tokio::spawn(check_mcp(server)))
        .collect();
    let llm = match state.llm.as_deref() {
        Some(llm) => Some(check_llm(llm).await),
        None => None,
    };

    let mut mcp = Vec::with_capacity(checks.len());
    for check in checks {
        mcp.push(check.await.map_err(|e| ApiError::Internal(e.into()))?);
    }

    Ok(Json(ConnectionsStatus { llm, mcp }))
}

async fn check_llm(llm: &Llm) -> LlmStatus {
    let started = Instant::now();
    let models = tokio::time::timeout(Duration::from_secs(10), llm.models())
        .await
        .unwrap_or_else(|_| Err(anyhow::anyhow!("no answer within 10 s")));
    let latency_ms = elapsed_ms(started);
    let (models, error) = match models {
        Ok(models) => (models, None),
        Err(error) => (Vec::new(), Some(short_error(&error))),
    };

    LlmStatus {
        base_url: llm.base_url().to_string(),
        model: llm.model().to_string(),
        ok: error.is_none(),
        latency_ms,
        model_listed: models.iter().any(|model| model == llm.model()),
        models,
        error,
    }
}

const PROBE_TIMEOUT: Duration = Duration::from_secs(4);

async fn check_mcp(server: McpServer) -> McpStatus {
    let started = Instant::now();
    // The page waits for its slowest source, and a healthy one answers well under a second.
    let tools = tokio::time::timeout(PROBE_TIMEOUT, server.list_tools())
        .await
        .unwrap_or_else(|_| Err(anyhow::anyhow!("no answer within 4 s")));
    let latency_ms = elapsed_ms(started);
    let (tools, error) = match tools {
        Ok(tools) => (tools, None),
        Err(error) => (Vec::new(), Some(short_error(&error))),
    };

    McpStatus {
        id: server.id,
        name: server.name,
        url: server.url,
        ok: error.is_none(),
        latency_ms,
        tools,
        error,
    }
}

/// Run a small LLM health-check completion and record usage plus audit.
pub(crate) async fn llm_test(
    State(state): State<AppState>,
    user: CurrentUser,
) -> ApiResult<Json<LlmTestResponse>> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;

    let Some(llm) = state.llm.as_ref() else {
        return Err(ApiError::BadRequest("llm_not_configured"));
    };

    let model = llm.model().to_string();
    let started = Instant::now();

    let completion = match ai::chat(
        &state,
        "You are a health check. Reply with a JSON object only.",
        "Reply with {\"status\":\"ok\"}.",
    )
    .await
    {
        Ok(completion) => completion,
        Err(error) => {
            // No tokens are known when the call itself failed, so only the audit row is written.
            if matches!(error, ApiError::Internal(_)) {
                let mut conn = basile_store::acquire(&state.pool).await?;
                record_audit(&mut conn, &user, Outcome::Error, json!({ "model": model })).await?;
            }
            return Err(error);
        }
    };

    let latency_ms = elapsed_ms(started);
    let prompt_tokens = i64::try_from(completion.prompt_tokens).unwrap_or(i64::MAX);
    let completion_tokens = i64::try_from(completion.completion_tokens).unwrap_or(i64::MAX);
    let reply = extract_json(&completion.content);
    let outcome = if reply.is_some() {
        Outcome::Ok
    } else {
        Outcome::Error
    };

    // Tokens are spent even when the reply is unusable, so usage is committed either way.
    let mut tx = basile_store::begin(&state.pool).await?;
    ai::record_usage(
        &mut tx,
        &user.principal.subject,
        "connections.llm-test",
        &model,
        &completion,
    )
    .await?;
    record_audit(
        &mut tx,
        &user,
        outcome,
        json!({
            "model": model,
            "prompt_tokens": prompt_tokens,
            "completion_tokens": completion_tokens,
            "latency_ms": latency_ms,
        }),
    )
    .await?;
    basile_store::commit(tx).await?;

    let reply = reply
        .ok_or_else(|| ApiError::Internal(anyhow::anyhow!("model reply is not a JSON object")))?;

    Ok(Json(LlmTestResponse {
        ok: true,
        reply,
        model,
        prompt_tokens,
        completion_tokens,
        latency_ms,
    }))
}

/// Return usage totals for the requested number of days.
pub(crate) async fn usage(
    State(state): State<AppState>,
    user: CurrentUser,
    Query(query): Query<UsageQuery>,
) -> ApiResult<Json<UsageResponse>> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;

    let days = query.days.unwrap_or(7).clamp(1, 90);
    let since = OffsetDateTime::now_utc() - time::Duration::days(days);

    let mut conn = basile_store::acquire(&state.pool).await?;
    let totals = basile_store::usage::totals_since(&mut conn, since).await?;

    let prompt_tokens = totals.iter().map(|total| total.prompt_tokens).sum();
    let completion_tokens = totals.iter().map(|total| total.completion_tokens).sum();
    let calls = totals.iter().map(|total| total.calls).sum();

    Ok(Json(UsageResponse {
        days,
        since,
        totals,
        prompt_tokens,
        completion_tokens,
        calls,
    }))
}

async fn record_audit(
    conn: &mut PgConnection,
    user: &CurrentUser,
    outcome: Outcome,
    details: serde_json::Value,
) -> ApiResult<()> {
    audit::record(
        conn,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action: AuditAction::LlmTest,
            target: "llm",
            outcome,
            details,
        },
    )
    .await?;
    Ok(())
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

pub(crate) fn short_error(error: &anyhow::Error) -> String {
    let message = error.to_string();

    if message.chars().count() > 200 {
        message.chars().take(200).collect()
    } else {
        message
    }
}

#[cfg(test)]
mod tests {
    use super::short_error;

    #[test]
    fn short_error_counts_characters() {
        let cjk = short_error(&anyhow::anyhow!("監".repeat(300)));
        assert_eq!(cjk.chars().count(), 200);
        assert!(cjk.chars().all(|c| c == '監'));

        let emoji = short_error(&anyhow::anyhow!("🔥".repeat(300)));
        assert_eq!(emoji.chars().count(), 200);
    }
}

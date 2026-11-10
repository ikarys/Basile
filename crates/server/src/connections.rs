//! Admin endpoints for platform connection health and usage.

use alert_sleuth_connectors::llm::Llm;
use alert_sleuth_connectors::mcp::{McpServer, McpTool};
use alert_sleuth_domain::policy::Action;
use alert_sleuth_store::audit::{self, AuditAction, NewAuditEvent, Outcome};
use axum::extract::{Query, State};
use axum::response::Json;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::{Duration, Instant};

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
    since: String,
    totals: Vec<alert_sleuth_store::usage::UsageTotal>,
    prompt_tokens: i64,
    completion_tokens: i64,
    calls: i64,
}

/// Report LLM and MCP connection health.
pub(crate) async fn status(
    State(state): State<AppState>,
    user: CurrentUser,
) -> ApiResult<Json<ConnectionsStatus>> {
    user.require(&state, Action::ManagePlatform).await?;

    let checks: Vec<_> = state
        .mcp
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

async fn check_mcp(server: McpServer) -> McpStatus {
    let started = Instant::now();
    let tools = server.list_tools().await;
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
    user.require(&state, Action::ManagePlatform).await?;

    let Some(llm) = state.llm.as_ref() else {
        return Err(ApiError::BadRequest(
            "the LLM gateway is not configured".to_string(),
        ));
    };

    let model = llm.model().to_string();
    let started = Instant::now();

    let result = ai::chat_json(
        &state,
        &user.principal.subject,
        "connections.llm-test",
        "You are a health check. Reply with a JSON object only.",
        "Reply with {\"status\":\"ok\"}.",
    )
    .await;

    let latency_ms = elapsed_ms(started);

    match result {
        Ok((reply, completion)) => {
            let prompt_tokens = i64::try_from(completion.prompt_tokens).unwrap_or(i64::MAX);
            let completion_tokens = i64::try_from(completion.completion_tokens).unwrap_or(i64::MAX);

            record_audit(
                &state,
                &user,
                Outcome::Ok,
                json!({
                    "model": model,
                    "prompt_tokens": prompt_tokens,
                    "completion_tokens": completion_tokens,
                    "latency_ms": latency_ms,
                }),
            )
            .await?;

            Ok(Json(LlmTestResponse {
                ok: true,
                reply,
                model,
                prompt_tokens,
                completion_tokens,
                latency_ms,
            }))
        }
        Err(error) => {
            if matches!(error, ApiError::Internal(_)) {
                record_audit(&state, &user, Outcome::Error, json!({ "model": model })).await?;
            }

            Err(error)
        }
    }
}

/// Return usage totals for the requested number of days.
pub(crate) async fn usage(
    State(state): State<AppState>,
    user: CurrentUser,
    Query(query): Query<UsageQuery>,
) -> ApiResult<Json<UsageResponse>> {
    user.require(&state, Action::ManagePlatform).await?;

    let days = query.days.unwrap_or(7).clamp(1, 90);
    let since = chrono::Utc::now() - chrono::Duration::days(days);

    let mut conn = alert_sleuth_store::acquire(&state.pool).await?;
    let totals = alert_sleuth_store::usage::totals_since(&mut conn, since).await?;

    let prompt_tokens = totals.iter().map(|total| total.prompt_tokens).sum();
    let completion_tokens = totals.iter().map(|total| total.completion_tokens).sum();
    let calls = totals.iter().map(|total| total.calls).sum();

    Ok(Json(UsageResponse {
        days,
        since: since.to_rfc3339(),
        totals,
        prompt_tokens,
        completion_tokens,
        calls,
    }))
}

async fn record_audit(
    state: &AppState,
    user: &CurrentUser,
    outcome: Outcome,
    details: serde_json::Value,
) -> ApiResult<()> {
    let mut tx = alert_sleuth_store::begin(&state.pool).await?;

    audit::record(
        &mut tx,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action: AuditAction::LlmTest,
            target: "llm",
            outcome,
            details,
        },
    )
    .await
    .map_err(|e| ApiError::Internal(anyhow::anyhow!("{e}")))?;

    alert_sleuth_store::commit(tx).await?;

    Ok(())
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn short_error(error: &anyhow::Error) -> String {
    let message = error.to_string();

    if message.chars().count() > 200 {
        message.chars().take(200).collect()
    } else {
        message
    }
}

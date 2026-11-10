//! LLM calls made on behalf of a user, and the usage ledger entry they owe.

use alert_sleuth_connectors::llm::Completion;
use alert_sleuth_store::PgConnection;
use serde_json::json;

use crate::AppState;
use crate::error::{ApiError, ApiResult};

/// One completion from the gateway. Holds no database connection while the model works.
pub async fn chat(state: &AppState, system: &str, user: &str) -> ApiResult<Completion> {
    let llm = state
        .llm
        .as_ref()
        .ok_or_else(|| ApiError::BadRequest("llm_not_configured"))?;

    let messages = vec![json!({ "role": "user", "content": user })];
    llm.chat(system, messages, json!([]))
        .await
        .map_err(ApiError::Internal)
}

/// Record the tokens a completion spent; call it in the same transaction as the action's audit row.
pub async fn record_usage(
    conn: &mut PgConnection,
    actor: &str,
    tool: &str,
    model: &str,
    completion: &Completion,
) -> ApiResult<()> {
    alert_sleuth_store::usage::record(
        conn,
        actor,
        tool,
        model,
        i64::try_from(completion.prompt_tokens).unwrap_or(i64::MAX),
        i64::try_from(completion.completion_tokens).unwrap_or(i64::MAX),
        i64::try_from(completion.cached_tokens).unwrap_or(i64::MAX),
    )
    .await?;
    Ok(())
}

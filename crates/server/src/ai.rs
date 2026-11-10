//! LLM calls made on behalf of a user, with usage recorded.

use alert_sleuth_connectors::llm::{Completion, extract_json};
use serde_json::json;

use crate::{AppState, error::ApiError};

/// Ask the gateway for a JSON object and always record the tokens in the usage ledger under `tool`.
pub async fn chat_json(
    state: &AppState,
    actor: &str,
    tool: &str,
    system: &str,
    user: &str,
) -> crate::error::ApiResult<(serde_json::Value, Completion)> {
    let llm = state
        .llm
        .as_ref()
        .ok_or_else(|| ApiError::BadRequest("the LLM gateway is not configured".to_string()))?;

    let messages = vec![json!({ "role": "user", "content": user })];
    let completion = llm
        .chat(
            system,
            messages,
            json!([]),
            std::time::Duration::from_secs(120),
        )
        .await
        .map_err(ApiError::Internal)?;

    let mut conn = alert_sleuth_store::acquire(&state.pool).await?;
    alert_sleuth_store::usage::record(
        &mut conn,
        actor,
        tool,
        llm.model(),
        i64::try_from(completion.prompt_tokens).unwrap_or(i64::MAX),
        i64::try_from(completion.completion_tokens).unwrap_or(i64::MAX),
    )
    .await?;

    // Tokens are spent even when the reply is unusable, so usage is recorded first.
    let value = extract_json(&completion.content)
        .ok_or_else(|| ApiError::Internal(anyhow::anyhow!("model reply is not a JSON object")))?;
    Ok((value, completion))
}

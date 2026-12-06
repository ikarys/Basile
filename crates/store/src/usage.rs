use rango::prelude::*;
use serde::Serialize;
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::models::UsageRecord;

/// Record a usage event.
pub async fn record(
    conn: &mut PgConnection,
    actor: &str,
    tool: &str,
    model: &str,
    prompt_tokens: i64,
    completion_tokens: i64,
    cached_tokens: i64,
) -> Result<UsageRecord> {
    let row = UsageRecord {
        id: FieldAutoBigInt::default(),
        at: FieldDateTime::from(OffsetDateTime::now_utc()),
        actor: FieldText::from(actor.to_string()),
        tool: FieldVarchar::new(tool)?,
        model: FieldText::from(model.to_string()),
        prompt_tokens: FieldBigInt::from(prompt_tokens),
        completion_tokens: FieldBigInt::from(completion_tokens),
        cached_tokens: FieldBigInt::from(cached_tokens),
    };

    insert(conn, row).await
}

/// Usage totals per actor and tool since a point in time, most tokens first.
#[derive(Clone, Debug, Serialize)]
pub struct UsageTotal {
    pub actor: String,
    pub tool: String,
    pub calls: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
}

/// Usage totals per actor and tool since a point in time, most tokens first.
pub async fn totals_since(
    conn: &mut PgConnection,
    since: OffsetDateTime,
) -> crate::Result<Vec<UsageTotal>> {
    let rows = sqlx::query_as::<_, (String, String, i64, i64, i64)>(
        "SELECT actor, tool, COUNT(*)::bigint, COALESCE(SUM(prompt_tokens), 0)::bigint, COALESCE(SUM(completion_tokens), 0)::bigint \
         FROM usage_record \
         WHERE at >= $1 \
         GROUP BY actor, tool \
         ORDER BY SUM(prompt_tokens) + SUM(completion_tokens) DESC, actor, tool",
    )
    .bind(since)
    .fetch_all(&mut *conn)
    .await
    .map_err(|e| crate::Error::Database {
        code: None,
        message: e.to_string(),
    })?;

    Ok(rows
        .into_iter()
        .map(
            |(actor, tool, calls, prompt_tokens, completion_tokens)| UsageTotal {
                actor,
                tool,
                calls,
                prompt_tokens,
                completion_tokens,
            },
        )
        .collect())
}

/// When `tool` last recorded usage, if ever.
pub async fn last_at(conn: &mut PgConnection, tool: &str) -> crate::Result<Option<OffsetDateTime>> {
    sqlx::query_scalar("SELECT MAX(at) FROM usage_record WHERE tool = $1")
        .bind(tool)
        .fetch_one(&mut *conn)
        .await
        .map_err(crate::db)
}

use chrono::Utc;
use rango::prelude::*;
use sqlx::PgConnection;

use crate::models::UsageRecord;

/// Record a usage event.
pub async fn record(
    conn: &mut PgConnection,
    actor: &str,
    tool: &str,
    model: &str,
    prompt_tokens: i64,
    completion_tokens: i64,
) -> Result<UsageRecord> {
    let row = UsageRecord {
        id: FieldAutoBigInt::default(),
        at: FieldDateTime::from(Utc::now()),
        actor: FieldText::from(actor.to_string()),
        tool: FieldVarchar::new(tool)?,
        model: FieldText::from(model.to_string()),
        prompt_tokens: FieldBigInt::from(prompt_tokens),
        completion_tokens: FieldBigInt::from(completion_tokens),
    };
    insert(conn, row).await
}

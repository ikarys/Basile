use chrono::Utc;
use rango::prelude::*;
use sqlx::PgConnection;

use crate::models::AuditEvent;

/// Input for an audit event.
#[derive(Clone, Debug)]
pub struct NewAuditEvent<'a> {
    pub actor: &'a str,
    pub actor_name: &'a str,
    pub action: &'a str,
    pub target: &'a str,
    pub outcome: Outcome,
    pub details: serde_json::Value,
}

/// Audit outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    Denied,
    Error,
}

impl Outcome {
    /// Stable string form.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Denied => "denied",
            Self::Error => "error",
        }
    }
}

/// Record an audit event in the current transaction.
pub async fn record(conn: &mut PgConnection, event: NewAuditEvent<'_>) -> Result<AuditEvent> {
    let row = AuditEvent {
        id: FieldAutoBigInt::default(),
        at: FieldDateTime::from(Utc::now()),
        actor: FieldText::from(event.actor.to_string()),
        actor_name: FieldText::from(event.actor_name.to_string()),
        action: FieldVarchar::new(event.action)?,
        target: FieldText::from(event.target.to_string()),
        outcome: FieldVarchar::new(event.outcome.as_str())?,
        details: FieldJson::from(event.details),
    };

    let saved = insert(conn, row).await?;

    tracing::info!(
        target: "audit",
        actor = event.actor,
        action = event.action,
        target_ref = event.target,
        outcome = event.outcome.as_str(),
        "audit"
    );

    Ok(saved)
}

/// Filter for listing audit events.
#[derive(Clone, Debug)]
pub struct AuditFilter<'a> {
    pub actor: Option<&'a str>,
    pub action: Option<&'a str>,
    pub before_id: Option<i64>,
    pub limit: i64,
}

/// List audit events newest first.
pub async fn list(conn: &mut PgConnection, filter: &AuditFilter<'_>) -> Result<Vec<AuditEvent>> {
    let limit = filter.limit.clamp(1, 500);
    let mut sql = String::from("SELECT * FROM audit_event WHERE 1 = 1");
    let mut params: Vec<SqlValue> = Vec::new();
    let mut idx = 1;

    if let Some(actor) = filter.actor {
        sql.push_str(" AND actor = $");
        sql.push_str(&idx.to_string());
        params.push(SqlValue::Text(actor.to_string()));
        idx += 1;
    }

    if let Some(action) = filter.action {
        sql.push_str(" AND action = $");
        sql.push_str(&idx.to_string());
        params.push(SqlValue::Text(action.to_string()));
        idx += 1;
    }

    if let Some(before_id) = filter.before_id {
        sql.push_str(" AND id < $");
        sql.push_str(&idx.to_string());
        params.push(SqlValue::BigInt(before_id));
        idx += 1;
    }

    sql.push_str(" ORDER BY id DESC LIMIT $");
    sql.push_str(&idx.to_string());
    params.push(SqlValue::BigInt(limit));

    raw::<_, AuditEvent>(conn, &sql, params).await
}

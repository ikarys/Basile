use rango::prelude::*;
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::models::AuditEvent;

/// Input for an audit event.
#[derive(Clone, Debug)]
pub struct NewAuditEvent<'a> {
    pub actor: &'a str,
    pub actor_name: &'a str,
    pub action: AuditAction,
    pub target: &'a str,
    pub outcome: Outcome,
    pub details: serde_json::Value,
}

/// What an audit event records. The string form is stored and filtered on, so it never changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditAction {
    AuthLogin,
    AuthLogout,
    AccessDenied,
    LlmTest,
    ModelSet,
    LocalAccountCreate,
    PasswordSet,
    TeamCreate,
    TeamDelete,
    TeamGroupsSet,
    TeamMembersSet,
    AccountResetLink,
    AccountDelete,
    ToolPolicySet,
    ToolReviewed,
    CaseOpen,
    CaseFollowUp,
    RunCancel,
    MapAliasUpdated,
    MapRelationUpdated,
    MapNoteUpdated,
    DiscoveryStarted,
    AlertCorrelationRun,
    PlatformSettingUpdated,
    LeadAdded,
    LeadDismissed,
    EvidenceRejected,
    EvidenceRestored,
    CaseStatusChanged,
    CaseDeleted,
    McpServerCreated,
    McpServerUpdated,
    McpServerDeleted,
    McpOauthConnected,
    McpOauthDisconnected,
    RecipeCreated,
    RecipeUpdated,
    RecipeDeleted,
    ProposalDecided,
    AlertWebhookRotated,
    AlertWebhookDeleted,
}

impl AuditAction {
    /// Stable string form.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AuthLogin => "auth.login",
            Self::AuthLogout => "auth.logout",
            Self::AccessDenied => "access.denied",
            Self::LlmTest => "llm.test",
            Self::ModelSet => "model.set",
            Self::LocalAccountCreate => "account.create",
            Self::PasswordSet => "account.password_set",
            Self::TeamCreate => "team.create",
            Self::TeamDelete => "team.delete",
            Self::TeamGroupsSet => "team.groups_set",
            Self::TeamMembersSet => "team.members_set",
            Self::AccountResetLink => "account.reset_link",
            Self::AccountDelete => "account.delete",
            Self::ToolPolicySet => "tool.policy_set",
            Self::ToolReviewed => "tool.reviewed",
            Self::CaseOpen => "case.open",
            Self::CaseFollowUp => "case.follow_up",
            Self::RunCancel => "run.cancel",
            Self::MapAliasUpdated => "map.alias_updated",
            Self::MapRelationUpdated => "map.relation_updated",
            Self::MapNoteUpdated => "map.note_updated",
            Self::DiscoveryStarted => "discovery.started",
            Self::AlertCorrelationRun => "analytics.alert_correlation",
            Self::PlatformSettingUpdated => "platform.setting_updated",
            Self::LeadAdded => "lead.added",
            Self::LeadDismissed => "lead.dismissed",
            Self::EvidenceRejected => "evidence.rejected",
            Self::EvidenceRestored => "evidence.restored",
            Self::CaseStatusChanged => "case.status_changed",
            Self::CaseDeleted => "case.deleted",
            Self::McpServerCreated => "mcp_server.created",
            Self::McpServerUpdated => "mcp_server.updated",
            Self::McpServerDeleted => "mcp_server.deleted",
            Self::McpOauthConnected => "mcp_oauth.connected",
            Self::McpOauthDisconnected => "mcp_oauth.disconnected",
            Self::RecipeCreated => "recipe.created",
            Self::RecipeUpdated => "recipe.updated",
            Self::RecipeDeleted => "recipe.deleted",
            Self::ProposalDecided => "proposal.decided",
            Self::AlertWebhookRotated => "alert_webhook.rotated",
            Self::AlertWebhookDeleted => "alert_webhook.deleted",
        }
    }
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
        at: FieldDateTime::from(OffsetDateTime::now_utc()),
        actor: FieldText::from(event.actor.to_string()),
        actor_name: FieldText::from(event.actor_name.to_string()),
        action: FieldVarchar::new(event.action.as_str())?,
        target: FieldText::from(event.target.to_string()),
        outcome: FieldVarchar::new(event.outcome.as_str())?,
        details: FieldJson::from(event.details),
    };

    let saved = insert(conn, row).await?;

    tracing::info!(
        target: "audit",
        actor = event.actor,
        action = event.action.as_str(),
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

/// Largest page `list` returns.
pub const MAX_LIMIT: i64 = 500;

/// The page size `list` actually uses for a requested one.
pub fn effective_limit(requested: i64) -> i64 {
    requested.clamp(1, MAX_LIMIT)
}

/// List audit events newest first, at most `effective_limit(filter.limit)` of them.
pub async fn list(conn: &mut PgConnection, filter: &AuditFilter<'_>) -> Result<Vec<AuditEvent>> {
    let limit = effective_limit(filter.limit);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_action_strings_are_stable() {
        assert_eq!(AuditAction::AuthLogin.as_str(), "auth.login");
        assert_eq!(AuditAction::AuthLogout.as_str(), "auth.logout");
        assert_eq!(AuditAction::AccessDenied.as_str(), "access.denied");
        assert_eq!(AuditAction::LlmTest.as_str(), "llm.test");
        assert_eq!(AuditAction::ModelSet.as_str(), "model.set");
        assert_eq!(AuditAction::CaseOpen.as_str(), "case.open");
        assert_eq!(AuditAction::RunCancel.as_str(), "run.cancel");
        assert_eq!(
            AuditAction::PlatformSettingUpdated.as_str(),
            "platform.setting_updated"
        );
        assert_eq!(AuditAction::LeadAdded.as_str(), "lead.added");
        assert_eq!(AuditAction::LeadDismissed.as_str(), "lead.dismissed");
        assert_eq!(AuditAction::EvidenceRejected.as_str(), "evidence.rejected");
        assert_eq!(AuditAction::EvidenceRestored.as_str(), "evidence.restored");
        assert_eq!(
            AuditAction::CaseStatusChanged.as_str(),
            "case.status_changed"
        );
        assert_eq!(AuditAction::McpServerCreated.as_str(), "mcp_server.created");
        assert_eq!(AuditAction::McpServerUpdated.as_str(), "mcp_server.updated");
        assert_eq!(AuditAction::McpServerDeleted.as_str(), "mcp_server.deleted");
        assert_eq!(
            AuditAction::McpOauthConnected.as_str(),
            "mcp_oauth.connected"
        );
        assert_eq!(
            AuditAction::McpOauthDisconnected.as_str(),
            "mcp_oauth.disconnected"
        );
        assert_eq!(AuditAction::RecipeCreated.as_str(), "recipe.created");
        assert_eq!(AuditAction::RecipeUpdated.as_str(), "recipe.updated");
        assert_eq!(AuditAction::RecipeDeleted.as_str(), "recipe.deleted");
        assert_eq!(AuditAction::ProposalDecided.as_str(), "proposal.decided");
        assert_eq!(
            AuditAction::AlertWebhookRotated.as_str(),
            "alert_webhook.rotated"
        );
        assert_eq!(
            AuditAction::AlertWebhookDeleted.as_str(),
            "alert_webhook.deleted"
        );
    }
}

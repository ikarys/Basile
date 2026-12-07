use rango::prelude::*;

#[derive(Model, Clone, Debug)]
#[model(table = "app_user")]
pub struct AppUser {
    pub id: FieldUuid,
    #[field(unique)]
    pub subject: FieldVarchar<1, 255>,
    pub email: Option<FieldText>,
    pub name: FieldText,
    pub created_at: FieldDateTime,
    pub last_login_at: FieldDateTime,
    /// BCP 47 tag the user picked; `None` follows the browser.
    pub locale: Option<FieldVarchar<2, 35>>,
}

#[derive(Model, Clone, Debug)]
#[model(table = "session")]
pub struct Session {
    pub id: FieldUuid,
    #[field(unique)]
    pub token_hash: FieldVarchar<64, 64>,
    pub user_id: ForeignKey<AppUser>,
    /// Serialized `basile_domain::Access` captured at login.
    pub access: FieldJson,
    pub csrf_token: FieldVarchar<64, 64>,
    pub created_at: FieldDateTime,
    pub expires_at: FieldDateTime,
}

#[derive(Model, Clone, Debug)]
#[model(table = "audit_event")]
pub struct AuditEvent {
    pub id: FieldAutoBigInt,
    pub at: FieldDateTime,
    pub actor: FieldText,
    pub actor_name: FieldText,
    pub action: FieldVarchar<1, 100>,
    pub target: FieldText,
    pub outcome: FieldVarchar<1, 20>,
    pub details: FieldJson,
}

#[derive(Model, Clone, Debug)]
#[model(table = "usage_record")]
pub struct UsageRecord {
    pub id: FieldAutoBigInt,
    pub at: FieldDateTime,
    pub actor: FieldText,
    pub tool: FieldVarchar<1, 100>,
    pub model: FieldText,
    pub prompt_tokens: FieldBigInt,
    pub completion_tokens: FieldBigInt,
    #[field(default = "0")]
    pub cached_tokens: FieldBigInt,
}

#[derive(Model, Clone, Debug)]
#[model(table = "job")]
pub struct Job {
    pub id: FieldUuid,
    pub kind: FieldVarchar<1, 100>,
    pub payload: FieldJson,
    pub status: FieldVarchar<1, 20>,
    pub attempts: FieldInt,
    pub run_after: FieldDateTime,
    pub locked_at: Option<FieldDateTime>,
    pub locked_by: Option<FieldText>,
    pub created_by: FieldText,
    pub result: Option<FieldJson>,
    pub error: Option<FieldText>,
    pub created_at: FieldDateTime,
    pub updated_at: FieldDateTime,
}

#[derive(Model, Clone, Debug)]
#[model(table = "team")]
pub struct Team {
    pub id: FieldUuid,
    #[field(unique)]
    pub name: FieldVarchar<1, 80>,
    pub created_at: FieldDateTime,
}

#[derive(Model, Clone, Debug)]
#[model(table = "team_group")]
pub struct TeamGroup {
    #[field(primary_key)]
    pub team_id: ForeignKey<Team>,
    #[field(primary_key)]
    pub idp_group: FieldVarchar<1, 255>,
    pub role: FieldVarchar<1, 16>,
}

#[derive(Model, Clone, Debug)]
#[model(table = "team_member")]
pub struct TeamMember {
    #[field(primary_key)]
    pub team_id: ForeignKey<Team>,
    #[field(primary_key)]
    pub user_id: ForeignKey<AppUser>,
    pub role: FieldVarchar<1, 16>,
}

#[derive(Model, Clone, Debug)]
#[model(table = "local_credential")]
pub struct LocalCredential {
    #[field(primary_key)]
    pub user_id: ForeignKey<AppUser>,
    #[field(unique)]
    pub username: FieldVarchar<1, 64>,
    pub password_hash: Option<FieldText>,
    #[field(default = "false")]
    pub platform_admin: FieldBool,
    #[field(unique)]
    pub set_token_hash: Option<FieldVarchar<64, 64>>,
    pub set_token_expires_at: Option<FieldDateTime>,
}

#[derive(Model, Clone, Debug)]
#[model(table = "login_failure")]
pub struct LoginFailure {
    pub id: FieldAutoBigInt,
    #[field(index)]
    pub key: FieldVarchar<1, 300>,
    pub failed_at: FieldDateTime,
}

#[derive(Model, Clone, Debug)]
#[model(table = "mcp_tool")]
pub struct McpTool {
    #[field(primary_key)]
    pub source_id: FieldVarchar<1, 64>,
    #[field(primary_key)]
    pub name: FieldVarchar<1, 255>,
    pub hint_category: FieldVarchar<1, 16>,
    pub category_override: Option<FieldVarchar<1, 16>>,
    #[field(default = "false")]
    pub reviewed: FieldBool,
    #[field(default = "true")]
    pub listed: FieldBool,
    pub first_seen: FieldDateTime,
}

/// An MCP server added from the UI; file-declared servers are not stored.
#[derive(Model, Clone, Debug)]
#[model(table = "mcp_server")]
pub struct McpServer {
    #[field(primary_key)]
    pub id: FieldVarchar<1, 64>,
    pub name: FieldVarchar<1, 255>,
    pub url: FieldVarchar<1, 2048>,
    #[field(default = "true")]
    pub enabled: FieldBool,
    pub allowed_tools: Option<FieldJson>,
    pub fan_out: Option<FieldJson>,
    /// A legacy sealed Bearer token, converted to `headers` at startup by
    /// `mcp_servers::convert_legacy_keys`; dropped in the next release.
    pub api_key: Option<FieldBytes>,
    /// `secret_box` ciphertext of the JSON `Vec<basile_domain::headers::Header>`, bound to `id`.
    pub headers: Option<FieldBytes>,
    /// `headers` or `oauth`; an OAuth source stores no headers.
    #[field(default = "'headers'")]
    pub auth: FieldVarchar<1, 16>,
    /// `secret_box` ciphertext of the JSON `mcp_oauth::OAuthClient` registered at the first
    /// connect, bound to `id`; cleared with every token when the URL changes.
    pub oauth_client: Option<FieldBytes>,
    pub created_by: Option<FieldUuid>,
    pub created_at: FieldDateTime,
    pub updated_at: FieldDateTime,
}

/// An OAuth connect in progress, keyed by the SHA-256 of its `state`; used once, within
/// 10 minutes. `source_id` cascades from `mcp_server`, which `ForeignKey` (UUID only) cannot
/// express; the migration carries it.
#[derive(Model, Clone, Debug)]
#[model(table = "mcp_oauth_state")]
pub struct McpOauthState {
    #[field(primary_key)]
    pub state_hash: FieldVarchar<64, 64>,
    pub source_id: FieldVarchar<1, 64>,
    /// Whose token the connect stores: `None` for the source token.
    #[field(on_delete = "cascade")]
    pub owner: Option<ForeignKey<AppUser>>,
    /// The user who started the connect; only their session may complete it.
    #[field(on_delete = "cascade")]
    pub started_by: ForeignKey<AppUser>,
    /// `secret_box` ciphertext of rmcp's `StoredAuthorizationState` (the PKCE verifier).
    pub pkce: FieldBytes,
    pub return_to: FieldVarchar<1, 512>,
    pub created_at: FieldDateTime,
}

/// The OAuth token of one owner of a source: `user_id` NULL is the source token. Unique per
/// (source, owner) with NULLs not distinct, and `source_id` cascades from `mcp_server`; the
/// migration carries both.
#[derive(Model, Clone, Debug)]
#[model(table = "mcp_oauth_token")]
pub struct McpOauthToken {
    pub id: FieldUuid,
    pub source_id: FieldVarchar<1, 64>,
    #[field(on_delete = "cascade")]
    pub user_id: Option<ForeignKey<AppUser>>,
    /// `secret_box` ciphertext of rmcp's `StoredCredentials`, bound to source and owner.
    pub credentials: FieldBytes,
    #[field(on_delete = "set_null")]
    pub connected_by: Option<ForeignKey<AppUser>>,
    pub connected_at: FieldDateTime,
    /// Set when the authorization server rejected the refresh token.
    #[field(default = "false")]
    pub needs_reconnect: FieldBool,
}

/// The model connection set from the UI: one row, `id` is always true.
#[derive(Model, Clone, Debug)]
#[model(table = "llm_setting")]
pub struct LlmSetting {
    #[field(primary_key, default = "true")]
    pub id: FieldBool,
    pub base_url: FieldVarchar<1, 2000>,
    pub model: FieldVarchar<1, 200>,
    /// `secret_box` ciphertext of the API key, bound to `llm_setting::LABEL`.
    pub api_key: Option<FieldBytes>,
    #[field(default = "now()")]
    pub updated_at: FieldDateTime,
}

#[derive(Model, Clone, Debug)]
#[model(table = "tool_policy")]
pub struct ToolPolicy {
    pub id: FieldUuid,
    pub team_id: Option<ForeignKey<Team>>,
    pub source_id: FieldVarchar<1, 64>,
    pub read: FieldBool,
    pub write: FieldBool,
    pub destructive: FieldBool,
    pub overrides: FieldJson,
}

#[derive(Model, Clone, Debug)]
#[model(table = "case")]
pub struct Case {
    pub id: FieldUuid,
    /// NULL only for discovery cases, which belong to no team.
    pub team_id: Option<ForeignKey<Team>>,
    /// `ask`, `discovery` or `alert`.
    #[field(default = "'ask'")]
    pub kind: FieldVarchar<1, 16>,
    pub question: FieldText,
    #[field(default = "'open'")]
    pub status: FieldVarchar<1, 16>,
    /// Restrict: deleting a user must not wipe a team's investigation history.
    #[field(on_delete = "restrict")]
    pub created_by: ForeignKey<AppUser>,
    pub created_at: FieldDateTime,
    /// BIGINT foreign key to `lead` (ON DELETE SET NULL), which `ForeignKey` cannot express.
    pub retained_lead_id: Option<FieldBigInt>,
    #[field(on_delete = "set_null")]
    pub closed_by: Option<ForeignKey<AppUser>>,
    pub closed_at: Option<FieldDateTime>,
    /// Alertmanager group key; set exactly on `alert` cases.
    pub alert_group: Option<FieldText>,
}

#[derive(Model, Clone, Debug)]
#[model(table = "run")]
pub struct Run {
    pub id: FieldUuid,
    pub case_id: ForeignKey<Case>,
    pub status: FieldVarchar<1, 24>,
    /// Tool snapshot taken at run start; the model only ever sees this.
    pub toolset: FieldJson,
    pub budget: FieldJson,
    pub used: FieldJson,
    #[field(default = "false")]
    pub cancel_requested: FieldBool,
    pub conclusion: Option<FieldText>,
    /// Evidence ids cited by the conclusion that are not admitted evidence of the case (JSON array).
    pub unsupported_citations: Option<FieldJson>,
    pub error: Option<FieldText>,
    /// Kind of the component that drives the run; `None` means the case's own kind.
    pub component: Option<FieldVarchar<1, 24>>,
    /// Who asked for the run; `None` for alert, handover and scheduled runs. An OAuth source is
    /// called with this user's token when they connected one.
    #[field(on_delete = "set_null")]
    pub requested_by: Option<ForeignKey<AppUser>>,
    pub created_at: FieldDateTime,
    pub updated_at: FieldDateTime,
}

#[derive(Model, Clone, Debug)]
#[model(table = "run_step")]
pub struct RunStep {
    #[field(primary_key)]
    pub run_id: ForeignKey<Run>,
    #[field(primary_key)]
    pub seq: FieldInt,
    pub kind: FieldVarchar<1, 24>,
    pub payload: FieldJson,
    pub created_at: FieldDateTime,
}

#[derive(Model, Clone, Debug)]
#[model(table = "evidence")]
pub struct Evidence {
    pub id: FieldAutoBigInt,
    pub case_id: ForeignKey<Case>,
    pub run_id: FieldUuid,
    pub source: FieldVarchar<1, 64>,
    pub tool: FieldVarchar<1, 255>,
    pub arguments: FieldJson,
    pub collected_at: FieldDateTime,
    pub collector: FieldVarchar<1, 32>,
    /// Redacted, capped tool output.
    pub raw: FieldText,
    pub raw_sha256: FieldVarchar<64, 64>,
    pub raw_chars: FieldBigInt,
    pub truncated: FieldBool,
    pub compact: FieldText,
    #[field(default = "'admitted'")]
    pub admission: FieldVarchar<1, 16>,
    pub admission_reason: Option<FieldVarchar<1, 500>>,
    #[field(on_delete = "set_null")]
    pub admission_by: Option<ForeignKey<AppUser>>,
    /// The call's arguments used a selector from an unverified map entry.
    #[field(default = "false")]
    pub via_unverified: FieldBool,
}

/// A hypothesis of a case.
#[derive(Model, Clone, Debug)]
#[model(table = "lead")]
pub struct Lead {
    pub id: FieldAutoBigInt,
    pub case_id: ForeignKey<Case>,
    pub title: FieldVarchar<1, 200>,
    #[field(default = "'open'")]
    pub status: FieldVarchar<1, 16>,
    pub origin: FieldVarchar<1, 16>,
    pub reason: Option<FieldVarchar<1, 500>>,
    #[field(on_delete = "set_null")]
    pub created_by: Option<ForeignKey<AppUser>>,
    pub created_at: FieldDateTime,
    pub updated_at: FieldDateTime,
}

/// Evidence weighed for or against a lead. Both ids are BIGINT foreign keys (ON DELETE CASCADE)
/// that `ForeignKey` cannot express; the migration carries them.
#[derive(Model, Clone, Debug)]
#[model(table = "lead_link")]
pub struct LeadLink {
    #[field(primary_key)]
    pub lead_id: FieldBigInt,
    #[field(primary_key)]
    pub evidence_id: FieldBigInt,
    pub stance: FieldVarchar<1, 8>,
    pub strength: FieldVarchar<1, 8>,
    pub created_at: FieldDateTime,
}

#[derive(Model, Clone, Debug)]
#[model(table = "entity")]
pub struct Entity {
    pub id: FieldAutoBigInt,
    #[field(unique)]
    pub name: FieldVarchar<1, 128>,
    pub kind: FieldVarchar<1, 16>,
    pub created_at: FieldDateTime,
}

/// How one source names an entity. `entity_id` and `evidence_id` are BIGINT foreign keys that
/// rango's `ForeignKey` (UUID only) cannot express, and (entity_id, source, selector) is unique;
/// the migration carries all of that.
#[derive(Model, Clone, Debug)]
#[model(table = "entity_alias")]
pub struct EntityAlias {
    pub id: FieldAutoBigInt,
    pub entity_id: FieldBigInt,
    pub source: FieldVarchar<1, 64>,
    pub selector: FieldVarchar<1, 512>,
    pub origin: FieldVarchar<1, 16>,
    pub status: FieldVarchar<1, 16>,
    pub evidence_id: Option<FieldBigInt>,
    #[field(default = "0")]
    pub hits: FieldBigInt,
    #[field(default = "0")]
    pub misses_in_a_row: FieldBigInt,
    pub last_used_at: Option<FieldDateTime>,
    pub created_at: FieldDateTime,
    pub updated_at: FieldDateTime,
}

/// A learned link between two entities. The entity ids and `evidence_id` are BIGINT foreign keys
/// that rango's `ForeignKey` (UUID only) cannot express, and (from_entity_id, kind,
/// to_entity_id) is unique; the migration carries all of that (evidence_id cascades) plus the evidence rule.
#[derive(Model, Clone, Debug)]
#[model(table = "entity_relation")]
pub struct EntityRelation {
    pub id: FieldAutoBigInt,
    pub from_entity_id: FieldBigInt,
    pub kind: FieldVarchar<1, 16>,
    pub to_entity_id: FieldBigInt,
    pub signal: FieldVarchar<1, 16>,
    #[field(default = "1")]
    pub support: FieldBigInt,
    pub evidence_id: Option<FieldBigInt>,
    pub origin: FieldVarchar<1, 16>,
    #[field(default = "'proposed'")]
    pub status: FieldVarchar<1, 16>,
    #[field(default = "0")]
    pub misses_in_a_row: FieldBigInt,
    pub last_seen_at: FieldDateTime,
    pub created_at: FieldDateTime,
    pub updated_at: FieldDateTime,
}

#[derive(Model, Clone, Debug)]
#[model(table = "source_note")]
pub struct SourceNote {
    #[field(primary_key)]
    pub source: FieldVarchar<1, 64>,
    pub body: FieldVarchar<0, 2000>,
    pub origin: FieldVarchar<1, 16>,
    pub status: FieldVarchar<1, 16>,
    pub updated_by: Option<FieldUuid>,
    pub updated_at: FieldDateTime,
}

#[derive(Model, Clone, Debug)]
#[model(table = "platform_setting")]
pub struct PlatformSetting {
    #[field(primary_key)]
    pub key: FieldVarchar<1, 64>,
    pub value: FieldBigInt,
    pub updated_by: Option<FieldUuid>,
    #[field(default = "now()")]
    pub updated_at: FieldDateTime,
}

/// Shared cache of read-tool answers. The migration makes it UNLOGGED: losing it on a crash
/// only costs a refetch.
#[derive(Model, Clone, Debug)]
#[model(table = "source_cache")]
pub struct SourceCache {
    #[field(primary_key)]
    pub key: FieldVarchar<64, 64>,
    pub source: FieldVarchar<1, 64>,
    pub tool: FieldVarchar<1, 255>,
    pub raw: FieldText,
    pub raw_chars: FieldBigInt,
    pub truncated: FieldBool,
    pub fetched_at: FieldDateTime,
    #[field(index)]
    pub expires_at: FieldDateTime,
}

/// Limier recipe override or custom recipe. A built-in has a row only once an admin edited or
/// disabled it; a NULL `yaml` keeps the embedded text, so an upgrade still ships its fixes.
#[derive(Model, Clone, Debug)]
#[model(table = "limier_recipe")]
pub struct LimierRecipe {
    #[field(primary_key)]
    pub id: FieldVarchar<1, 64>,
    pub yaml: Option<FieldText>,
    #[field(default = "true")]
    pub enabled: FieldBool,
    pub updated_by: Option<FieldUuid>,
    #[field(default = "now()")]
    pub updated_at: FieldDateTime,
}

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
    pub roles: FieldJson,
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

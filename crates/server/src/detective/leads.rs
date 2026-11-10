//! The lead tools of an investigation and the lead section of the turn message.
//!
//! Every rule is checked against the database on each call: the model's arguments are hostile
//! and the case may have changed (closed, lead dismissed, evidence rejected) since the last turn.
//! Titles, reasons and question text are never logged.

use alert_sleuth_domain::investigation::{
    Assessment, CaseStatus, EvidenceFact, LeadFact, LeadLine, LeadStatus, LinkFact, MAX_LEADS,
    MAX_LINKS, Origin, Stance, Strength, assess, can_transition, check_reason, check_title,
    render_lead, render_leads,
};
use alert_sleuth_domain::policy::{Action, Scope};
use alert_sleuth_forensics::redact;
use alert_sleuth_store::PgConnection;
use alert_sleuth_store::audit::{self, AuditAction, NewAuditEvent, Outcome};
use alert_sleuth_store::cases::{self, Case};
use alert_sleuth_store::leads::{self, Lead, LeadLink};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Json;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult};

/// Whether `name` is one of the lead tools.
pub fn is_lead_tool(name: &str) -> bool {
    matches!(name, "lead_open" | "lead_link" | "lead_set")
}

/// Stored leads always have an id; the model type is optional only for unsaved rows.
fn id_of(lead: &Lead) -> i64 {
    lead.id.0.unwrap_or_default()
}

fn fact(lead: &Lead) -> LeadFact {
    LeadFact {
        id: id_of(lead),
        status: status_of(lead),
    }
}

fn status_of(lead: &Lead) -> LeadStatus {
    LeadStatus::parse(&lead.status).unwrap_or(LeadStatus::Open)
}

fn link_fact(link: &LeadLink) -> Option<LinkFact> {
    Some(LinkFact {
        lead_id: link.lead_id.0,
        evidence_id: link.evidence_id.0,
        stance: Stance::parse(&link.stance)?,
        strength: Strength::parse(&link.strength)?,
    })
}

struct Loaded {
    leads: Vec<Lead>,
    links: Vec<LeadLink>,
    evidence: Vec<EvidenceFact>,
}

async fn load(conn: &mut PgConnection, case_id: Uuid) -> anyhow::Result<Loaded> {
    Ok(Loaded {
        leads: leads::for_case(conn, case_id).await?,
        links: leads::links_for_case(conn, case_id).await?,
        evidence: leads::evidence_facts(conn, case_id).await?,
    })
}

impl Loaded {
    fn assessment(&self) -> Assessment {
        let facts: Vec<LeadFact> = self.leads.iter().map(fact).collect();
        assess(&facts, &self.link_facts(false), &self.evidence)
    }

    /// The links of the case; with `admitted_only`, those to evidence a human has not rejected.
    fn link_facts(&self, admitted_only: bool) -> Vec<LinkFact> {
        self.links
            .iter()
            .filter_map(link_fact)
            .filter(|l| {
                !admitted_only
                    || self
                        .evidence
                        .iter()
                        .any(|e| e.id == l.evidence_id && e.admitted)
            })
            .collect()
    }

    fn line(&self, lead: &Lead) -> LeadLine {
        LeadLine {
            id: id_of(lead),
            title: lead.title.to_string(),
            status: status_of(lead),
            origin: Origin::parse(&lead.origin).unwrap_or(Origin::Agent),
            reason: lead.reason.as_ref().map(|r| r.to_string()),
        }
    }

    /// The model's line for one lead, as the tools return it.
    fn rendered(&self, lead_id: i64) -> Option<String> {
        let lead = self.leads.iter().find(|l| id_of(l) == lead_id)?;
        let score = self.assessment().scores.get(&lead_id).copied()?;
        Some(render_lead(&self.line(lead), &self.link_facts(true), score))
    }
}

/// Leads, their links and the computed confidence of a case.
pub async fn snapshot(
    conn: &mut PgConnection,
    case_id: Uuid,
) -> anyhow::Result<(Vec<Lead>, Vec<LeadLink>, Assessment)> {
    let loaded = load(conn, case_id).await?;
    let assessment = loaded.assessment();
    Ok((loaded.leads, loaded.links, assessment))
}

/// The lead section of the next turn message; empty for a case with no leads and no rejected
/// evidence.
pub async fn turn_section(conn: &mut PgConnection, case_id: Uuid) -> anyhow::Result<String> {
    let loaded = load(conn, case_id).await?;
    let lines: Vec<LeadLine> = loaded.leads.iter().map(|l| loaded.line(l)).collect();
    let rejected: Vec<i64> = loaded
        .evidence
        .iter()
        .filter(|e| !e.admitted)
        .map(|e| e.id)
        .collect();
    Ok(render_leads(
        &lines,
        &loaded.link_facts(true),
        &loaded.assessment(),
        &rejected,
    ))
}

fn refused(message: &str) -> anyhow::Result<String> {
    Ok(json!({ "refused": message }).to_string())
}

/// A checked and redacted text; redaction can lengthen it, so it is checked again.
fn clean(
    raw: &Value,
    check: fn(&str) -> Result<String, &'static str>,
    what: &'static str,
) -> Result<String, &'static str> {
    let text = raw.as_str().ok_or(what)?;
    check(&redact(&check(text)?))
}

/// Run one lead tool. Success is the lead's updated line; a refusal is `{"refused": ...}`, never
/// an error. `Err` is only a storage failure.
///
/// `conn` must be inside a transaction the caller commits: the case row is locked first, so the
/// open check, the counts and the write cannot interleave with a human action (a 21st lead, a
/// dismissal overwritten by `lead_set`).
pub async fn tool(
    conn: &mut PgConnection,
    case_id: Uuid,
    tool: &str,
    args: &Value,
) -> anyhow::Result<String> {
    let open = cases::lock(conn, case_id)
        .await?
        .is_some_and(|c| &*c.status == "open");
    if !open {
        return refused("The case is closed.");
    }
    let loaded = load(conn, case_id).await?;
    let lead_id = match tool {
        "lead_open" => {
            let title = match clean(&args["title"], check_title, "The title must be text.") {
                Ok(title) => title,
                Err(message) => return refused(message),
            };
            if loaded.leads.len() >= MAX_LEADS {
                return refused("Refused: the case already has 20 leads.");
            }
            let key = title.to_lowercase();
            if loaded.leads.iter().any(|l| {
                status_of(l) == LeadStatus::Dismissed && l.title.trim().to_lowercase() == key
            }) {
                return refused(
                    "Refused: a human dismissed a lead with this title; do not reopen it.",
                );
            }
            leads::create(conn, case_id, &title, Origin::Agent, None).await?
        }
        "lead_link" => {
            let (Some(lead_id), Some(evidence_id)) =
                (args["lead_id"].as_i64(), args["evidence_id"].as_i64())
            else {
                return refused("lead_id and evidence_id must be integers.");
            };
            let (Some(stance), Some(strength)) = (
                args["stance"].as_str().and_then(Stance::parse),
                args["strength"].as_str().and_then(Strength::parse),
            ) else {
                return refused("stance is for or against; strength is weak, moderate or strong.");
            };
            let Some(lead) = loaded.leads.iter().find(|l| id_of(l) == lead_id) else {
                return refused("No such lead in this case.");
            };
            let Some(evidence) = loaded.evidence.iter().find(|e| e.id == evidence_id) else {
                return refused("No such evidence in this case.");
            };
            if !evidence.admitted {
                return refused("Refused: this evidence was rejected by a human.");
            }
            if status_of(lead) == LeadStatus::Dismissed {
                return refused("Refused: a human dismissed this lead.");
            }
            let mine: Vec<&LeadLink> = loaded
                .links
                .iter()
                .filter(|k| k.lead_id.0 == lead_id)
                .collect();
            if mine.len() >= MAX_LINKS && !mine.iter().any(|k| k.evidence_id.0 == evidence_id) {
                return refused("Refused: the lead already has 50 evidence links.");
            }
            leads::link(conn, lead_id, evidence_id, stance, strength).await?;
            lead_id
        }
        "lead_set" => {
            let Some(lead_id) = args["lead_id"].as_i64() else {
                return refused("lead_id must be an integer.");
            };
            let status = match args["status"].as_str().and_then(LeadStatus::parse) {
                Some(s @ (LeadStatus::Supported | LeadStatus::Refuted)) => s,
                _ => return refused("status is supported or refuted."),
            };
            let reason = match clean(&args["reason"], check_reason, "The reason must be text.") {
                Ok(reason) => reason,
                Err(message) => return refused(message),
            };
            let Some(lead) = loaded.leads.iter().find(|l| id_of(l) == lead_id) else {
                return refused("No such lead in this case.");
            };
            if status_of(lead) == LeadStatus::Dismissed {
                return refused("Refused: a human dismissed this lead.");
            }
            let has_support = loaded
                .link_facts(true)
                .iter()
                .any(|l| l.lead_id == lead_id && l.stance == Stance::For);
            if status == LeadStatus::Supported && !has_support {
                return refused(
                    "Refused: link at least one piece of evidence for this lead first.",
                );
            }
            leads::set_status(conn, lead_id, status, Some(&reason)).await?;
            lead_id
        }
        _ => return refused("Unknown lead tool."),
    };
    let after = load(conn, case_id).await?;
    match after.rendered(lead_id) {
        Some(line) => Ok(line),
        None => Ok(json!({ "refused": "No such lead in this case." }).to_string()),
    }
}

// ---- human actions ----
//
// Every write runs in one transaction that locks the case row first and checks the case is open
// under that lock, then reads counts and state and writes. `tool` follows the same rule, so a
// human and the agent never interleave.

const INVALID: ApiError = ApiError::BadRequest("invalid_input");
const CLOSED: ApiError = ApiError::Conflict("case_closed");

/// A checked, redacted field from a request; the refusal text is for the model, not the client.
fn field(raw: &str, check: fn(&str) -> Result<String, &'static str>) -> ApiResult<String> {
    check(&redact(&check(raw).map_err(|_| INVALID)?)).map_err(|_| INVALID)
}

/// The case, with the caller's right checked against the case's own team (never one named by
/// the client). 404 when unknown; a discovery case has no leads or status, so 400 for anyone
/// allowed to see it. `close` selects `CloseCase` over `RunTool`.
async fn acting_case(
    state: &AppState,
    user: &CurrentUser,
    id: Uuid,
    close: bool,
) -> ApiResult<Uuid> {
    let case = {
        let mut conn = alert_sleuth_store::acquire(&state.pool).await?;
        cases::get(&mut conn, id).await?.ok_or(ApiError::NotFound)?
    };
    let Some(team) = case.team_id.as_ref().map(|t| t.0) else {
        user.require(state, Action::ManagePlatform, Scope::Platform)
            .await?;
        return Err(INVALID);
    };
    if close {
        let is_author = case.created_by.0 == user.user_id;
        user.require(state, Action::CloseCase, Scope::Case { team, is_author })
            .await?;
    } else {
        user.require(state, Action::RunTool, Scope::Team(team))
            .await?;
    }
    Ok(team)
}

/// Lock the case; 404 if gone, 409 `case_closed` unless open when `must_be_open`.
async fn lock_case(conn: &mut PgConnection, id: Uuid, must_be_open: bool) -> ApiResult<Case> {
    let case = cases::lock(conn, id).await?.ok_or(ApiError::NotFound)?;
    if must_be_open && &*case.status != CaseStatus::Open.as_str() {
        return Err(CLOSED);
    }
    Ok(case)
}

async fn record(
    conn: &mut PgConnection,
    user: &CurrentUser,
    action: AuditAction,
    case: Uuid,
    details: Value,
) -> ApiResult<()> {
    audit::record(
        conn,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action,
            target: &case.to_string(),
            outcome: Outcome::Ok,
            details,
        },
    )
    .await?;
    Ok(())
}

#[derive(Deserialize)]
pub(super) struct TitleBody {
    title: String,
}

#[derive(Deserialize)]
pub(super) struct ReasonBody {
    reason: String,
}

#[derive(Deserialize)]
pub(super) struct StatusBody {
    status: String,
    retained_lead: Option<i64>,
}

/// Add a human lead. Guards stored prompt injection (the title is checked and redacted before it
/// reaches the model) and the 20-lead cap under the case lock.
pub(super) async fn add(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(body): Json<TitleBody>,
) -> ApiResult<Json<Value>> {
    acting_case(&state, &user, id, false).await?;
    let title = field(&body.title, check_title)?;
    let mut tx = alert_sleuth_store::begin(&state.pool).await?;
    lock_case(&mut tx, id, true).await?;
    if leads::for_case(&mut tx, id).await?.len() >= MAX_LEADS {
        return Err(ApiError::Conflict("lead_limit"));
    }
    let lead = leads::create(&mut tx, id, &title, Origin::Human, Some(user.user_id)).await?;
    record(
        &mut tx,
        &user,
        AuditAction::LeadAdded,
        id,
        json!({ "lead_id": lead }),
    )
    .await?;
    alert_sleuth_store::commit(tx).await?;
    Ok(Json(json!({ "id": lead })))
}

/// Dismiss a lead of this case; the agent can no longer change or reopen it.
pub(super) async fn dismiss(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, lead_id)): Path<(Uuid, i64)>,
    Json(body): Json<ReasonBody>,
) -> ApiResult<StatusCode> {
    acting_case(&state, &user, id, false).await?;
    let reason = field(&body.reason, check_reason)?;
    let mut tx = alert_sleuth_store::begin(&state.pool).await?;
    lock_case(&mut tx, id, true).await?;
    let lead = leads::get(&mut tx, lead_id)
        .await?
        .filter(|l| l.case_id.0 == id)
        .ok_or(ApiError::NotFound)?;
    if status_of(&lead) == LeadStatus::Dismissed {
        return Err(ApiError::Conflict("invalid_transition"));
    }
    leads::set_status(&mut tx, lead_id, LeadStatus::Dismissed, Some(&reason)).await?;
    record(
        &mut tx,
        &user,
        AuditAction::LeadDismissed,
        id,
        json!({ "lead_id": lead_id }),
    )
    .await?;
    alert_sleuth_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Reject or restore one evidence row of this case (`reason` is `Some` to reject).
async fn admit(
    state: AppState,
    user: CurrentUser,
    id: Uuid,
    evidence_id: i64,
    reason: Option<String>,
) -> ApiResult<StatusCode> {
    let mut tx = alert_sleuth_store::begin(&state.pool).await?;
    lock_case(&mut tx, id, true).await?;
    cases::get_evidence(&mut tx, evidence_id)
        .await?
        .filter(|e| e.case_id.0 == id)
        .ok_or(ApiError::NotFound)?;
    let rejecting = reason.is_some();
    cases::set_admission(
        &mut tx,
        evidence_id,
        !rejecting,
        reason.as_deref(),
        Some(user.user_id),
    )
    .await?;
    let action = if rejecting {
        AuditAction::EvidenceRejected
    } else {
        AuditAction::EvidenceRestored
    };
    record(
        &mut tx,
        &user,
        action,
        id,
        json!({ "evidence_id": evidence_id }),
    )
    .await?;
    alert_sleuth_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Reject evidence: it leaves the confidence and cannot be cited.
pub(super) async fn reject(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, evidence_id)): Path<(Uuid, i64)>,
    Json(body): Json<ReasonBody>,
) -> ApiResult<StatusCode> {
    acting_case(&state, &user, id, false).await?;
    let reason = field(&body.reason, check_reason)?;
    admit(state, user, id, evidence_id, Some(reason)).await
}

/// Restore rejected evidence.
pub(super) async fn restore(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, evidence_id)): Path<(Uuid, i64)>,
) -> ApiResult<StatusCode> {
    acting_case(&state, &user, id, false).await?;
    admit(state, user, id, evidence_id, None).await
}

/// Change the case status. Closing also stops the case's run like Stop does.
pub(super) async fn status(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(body): Json<StatusBody>,
) -> ApiResult<StatusCode> {
    acting_case(&state, &user, id, true).await?;
    let to = CaseStatus::parse(&body.status).ok_or(INVALID)?;
    let mut tx = alert_sleuth_store::begin(&state.pool).await?;
    let case = lock_case(&mut tx, id, false).await?;
    let from = CaseStatus::parse(&case.status).unwrap_or(CaseStatus::Open);
    if !can_transition(from, to) {
        return Err(ApiError::Conflict("invalid_transition"));
    }
    let retained = match to {
        CaseStatus::Solved | CaseStatus::Unsolved => match body.retained_lead {
            Some(lead_id) => {
                let live = leads::get(&mut tx, lead_id).await?.is_some_and(|l| {
                    l.case_id.0 == id
                        && !matches!(status_of(&l), LeadStatus::Refuted | LeadStatus::Dismissed)
                });
                if !live {
                    return Err(INVALID);
                }
                Some(lead_id)
            }
            None if to == CaseStatus::Solved => return Err(INVALID),
            None => None,
        },
        CaseStatus::Cold => case.retained_lead_id.as_ref().map(|r| r.0),
        CaseStatus::Open => None,
    };
    cases::set_status(&mut tx, id, to, retained, Some(user.user_id)).await?;
    if to.is_closed()
        && let Some(run) = cases::run_for_case(&mut tx, id).await?
    {
        // A finished run answers false, which is fine here.
        cases::request_cancel(&mut tx, run.id.0).await?;
    }
    record(
        &mut tx,
        &user,
        AuditAction::CaseStatusChanged,
        id,
        json!({ "status": to.as_str(), "retained_lead": retained }),
    )
    .await?;
    alert_sleuth_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

//! HTTP API over cases: open, follow up, read, stream and cancel.
//!
//! Every handler loads the object first and then asks `policy::can` about the object's own team,
//! never about a team named by the caller, so another team's id cannot be read or acted on
//! (broken object-level authorization). A missing id is 404; an existing one the policy denies
//! is 403 and an audit row.

use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::time::Duration;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Json;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::{get, post, put};
use basile_domain::confidence::Confidence;
use basile_domain::policy::{self, Action, Scope};
use basile_domain::run::RunStatus;
use basile_store::audit::{self, AuditAction, NewAuditEvent, Outcome};
use basile_store::cases::{self, AddRun, ArchivedCase, Case, CaseSummary, Evidence, Run, Step};
use basile_store::{PgConnection, jobs, settings, teams};
use futures_util::stream::{self, Stream};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::{Date, OffsetDateTime};
use tokio::time::Instant;
use uuid::Uuid;

use super::leads;
use crate::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult};
use basile_precinct::leads::{snapshot, turn_section};
use basile_precinct::toolset::{
    available_connectors, map_for, snapshot_toolset, with_memory_tools,
};
use basile_precinct::worker;

const QUESTION_MAX_CHARS: usize = 4_000;
const LIST_LIMIT: i64 = 100;
/// Polling the step log is one indexed query per viewer per tick.
const POLL: Duration = Duration::from_secs(1);
/// A stream is closed after this long; the client resumes with `Last-Event-ID`.
const STREAM_MAX: Duration = Duration::from_secs(30 * 60);

/// Case routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/cases", get(list).post(open))
        .route("/api/archives", get(archives))
        .route("/api/cases/{id}", get(detail).delete(remove))
        .route("/api/cases/{id}/runs", post(follow_up))
        .route("/api/cases/{id}/events", get(events))
        .route("/api/cases/{id}/cancel", post(cancel))
        .route("/api/cases/{id}/leads", post(leads::add))
        .route("/api/cases/{id}/leads/{lid}/dismiss", post(leads::dismiss))
        .route("/api/cases/{id}/evidence/{eid}/reject", post(leads::reject))
        .route(
            "/api/cases/{id}/evidence/{eid}/restore",
            post(leads::restore),
        )
        .route("/api/cases/{id}/status", put(leads::status))
        .route("/api/teams/{team_id}/connectors", get(connectors))
        .route("/api/evidence/{id}", get(evidence))
}

#[derive(Deserialize)]
struct OpenBody {
    team_id: Uuid,
    question: String,
    #[serde(default)]
    connectors: Vec<String>,
    /// Minutes east of UTC on the asker's clock; places a time the question gives without a zone.
    #[serde(default)]
    utc_offset: Option<i16>,
    /// Run the full analysis (plan, fetch, synthesis); without it the message is a chat turn.
    #[serde(default)]
    full: bool,
}

#[derive(Deserialize)]
struct FollowUpBody {
    question: String,
    #[serde(default)]
    connectors: Vec<String>,
    /// Minutes east of UTC on the asker's clock; places a time the question gives without a zone.
    #[serde(default)]
    utc_offset: Option<i16>,
    /// Run the full analysis (plan, fetch, synthesis); without it the message is a chat turn.
    #[serde(default)]
    full: bool,
}

/// The asker's UTC offset, if it is one a real clock can show (UTC-14:00 to UTC+14:00).
fn checked_offset(offset: Option<i16>) -> ApiResult<Option<i16>> {
    match offset {
        Some(m) if !(-840..=840).contains(&m) => Err(ApiError::BadRequest("invalid_input")),
        _ => Ok(offset),
    }
}

/// The connectors a client may offer a turn: sorted and deduplicated.
///
/// Every id must be in `available` (the case team's own set), and a list longer than the
/// `configured` servers is refused before any lookup, so a hostile body costs nothing.
/// Guards broken access control and excessive agency.
fn checked_connectors(
    available: &[(String, String)],
    asked: Vec<String>,
    configured: usize,
) -> ApiResult<Vec<String>> {
    if asked.len() > configured
        || !asked
            .iter()
            .all(|id| available.iter().any(|(a, _)| a == id))
    {
        return Err(ApiError::BadRequest("connector_not_allowed"));
    }
    let mut asked = asked;
    asked.sort();
    asked.dedup();
    Ok(asked)
}

/// The connectors the team may offer a turn.
async fn connectors(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(team_id): Path<Uuid>,
) -> ApiResult<Json<Vec<Value>>> {
    user.require(&state, Action::RunTool, Scope::Team(team_id))
        .await?;
    let available = available_connectors(&state.precinct(), team_id)
        .await
        .map_err(ApiError::Internal)?;
    let servers = state.mcp.snapshot();
    let oauth = |id: &str| servers.iter().any(|s| s.id == id && s.is_oauth());
    Ok(Json(
        available
            .into_iter()
            .map(|(id, name)| json!({ "oauth": oauth(&id), "id": id, "name": name }))
            .collect(),
    ))
}

/// Open a case: snapshot the team's toolset, store the case and its run, queue the job and audit
/// the opening in one transaction. The question text is never audited or logged.
async fn open(
    State(state): State<AppState>,
    user: CurrentUser,
    Json(body): Json<OpenBody>,
) -> ApiResult<Json<Value>> {
    user.require(&state, Action::RunTool, Scope::Team(body.team_id))
        .await?;
    let question = body.question.trim();
    if !(1..=QUESTION_MAX_CHARS).contains(&question.chars().count()) {
        return Err(ApiError::BadRequest("invalid_input"));
    }
    let utc_offset = checked_offset(body.utc_offset)?;
    if state.llm.get().is_none() {
        return Err(ApiError::BadRequest("llm_not_configured"));
    }
    {
        let mut conn = basile_store::acquire(&state.pool).await?;
        if !teams::exists(&mut conn, body.team_id).await? {
            return Err(ApiError::NotFound);
        }
    }
    let available = available_connectors(&state.precinct(), body.team_id)
        .await
        .map_err(ApiError::Internal)?;
    let connectors = checked_connectors(&available, body.connectors, state.mcp.snapshot().len())?;
    let toolset = snapshot_toolset(
        &state.precinct(),
        body.team_id,
        &connectors,
        Some(user.user_id),
    )
    .await
    .map_err(ApiError::Internal)?;
    let toolset = with_memory_tools(
        toolset,
        &connectors,
        basile_investigator::DECLARATION.tool_kit,
    );

    let map = map_for(&state.precinct(), &connectors)
        .await
        .map_err(ApiError::Internal)?;
    let mut tx = basile_store::begin(&state.pool).await?;
    let budget = settings::load(&mut tx).await?.budget();
    let budget = if body.full { budget } else { budget.chat() };
    let (case, run) = cases::create(
        &mut tx,
        body.team_id,
        question,
        &connectors,
        utc_offset,
        user.user_id,
        serde_json::to_value(&toolset).map_err(|e| ApiError::Internal(e.into()))?,
        serde_json::to_value(budget).map_err(|e| ApiError::Internal(e.into()))?,
        &map,
        !body.full,
    )
    .await?;
    jobs::enqueue(
        &mut tx,
        worker::KIND,
        json!({ "run_id": run.id.0 }),
        &user.principal.subject,
    )
    .await?;
    audit::record(
        &mut tx,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action: AuditAction::CaseOpen,
            target: &case.id.0.to_string(),
            outcome: Outcome::Ok,
            details: json!({}),
        },
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(Json(json!({ "id": case.id.0 })))
}

/// Add a turn to a case. Authorization is on the loaded case's own team, never one named by the
/// client; everything is validated before the transaction, where the case row lock and the
/// latest-run check make a double submit a 409. The question text is never audited or logged.
async fn follow_up(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(body): Json<FollowUpBody>,
) -> ApiResult<Json<Value>> {
    let team_id = {
        let mut conn = basile_store::acquire(&state.pool).await?;
        authorized_case(&state, &user, &mut conn, id, Action::RunTool)
            .await?
            .1
    };
    // A discovery has no team and no conversation to continue.
    let team_id = team_id.ok_or(ApiError::BadRequest("invalid_input"))?;
    let question = body.question.trim();
    if !(1..=QUESTION_MAX_CHARS).contains(&question.chars().count()) {
        return Err(ApiError::BadRequest("invalid_input"));
    }
    let utc_offset = checked_offset(body.utc_offset)?;
    if state.llm.get().is_none() {
        return Err(ApiError::BadRequest("llm_not_configured"));
    }
    let available = available_connectors(&state.precinct(), team_id)
        .await
        .map_err(ApiError::Internal)?;
    let connectors = checked_connectors(&available, body.connectors, state.mcp.snapshot().len())?;
    let toolset = snapshot_toolset(&state.precinct(), team_id, &connectors, Some(user.user_id))
        .await
        .map_err(ApiError::Internal)?;
    let toolset = with_memory_tools(
        toolset,
        &connectors,
        basile_investigator::DECLARATION.tool_kit,
    );

    let map = map_for(&state.precinct(), &connectors)
        .await
        .map_err(ApiError::Internal)?;
    let mut tx = basile_store::begin(&state.pool).await?;
    let leads = turn_section(&mut tx, id)
        .await
        .map_err(ApiError::Internal)?;
    let budget = settings::load(&mut tx).await?.budget();
    let budget = if body.full { budget } else { budget.chat() };
    let run = match cases::add_run(
        &mut tx,
        id,
        question,
        &connectors,
        utc_offset,
        serde_json::to_value(&toolset).map_err(|e| ApiError::Internal(e.into()))?,
        serde_json::to_value(budget).map_err(|e| ApiError::Internal(e.into()))?,
        &map,
        &leads,
        !body.full,
        Some(user.user_id),
    )
    .await?
    {
        AddRun::Added(run) => run,
        AddRun::Busy => return Err(ApiError::Conflict("run_in_progress")),
        AddRun::Closed => return Err(ApiError::Conflict("case_closed")),
    };
    jobs::enqueue(
        &mut tx,
        worker::KIND,
        json!({ "run_id": run.id.0 }),
        &user.principal.subject,
    )
    .await?;
    audit::record(
        &mut tx,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action: AuditAction::CaseFollowUp,
            target: &id.to_string(),
            outcome: Outcome::Ok,
            details: json!({ "run_id": run.id.0 }),
        },
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(Json(json!({ "run_id": run.id.0 })))
}

/// Cases of every team the user may view; the filter is `policy::can` per team.
async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
) -> ApiResult<Json<Vec<ListedCase>>> {
    user.require(&state, Action::ViewPortal, Scope::Platform)
        .await?;
    let mut conn = basile_store::acquire(&state.pool).await?;
    let visible: HashMap<Uuid, String> = teams::list(&mut conn)
        .await?
        .iter()
        .filter(|team| policy::can(&user.principal, Action::ViewTeam, Scope::Team(team.id.0)))
        .map(|team| (team.id.0, team.name.to_string()))
        .collect();
    let ids: Vec<Uuid> = visible.keys().copied().collect();
    let listed = cases::list_for_teams(&mut conn, &ids, LIST_LIMIT)
        .await?
        .into_iter()
        .map(|case| ListedCase {
            team_name: visible
                .get(&case.team_id.unwrap_or_default())
                .cloned()
                .unwrap_or_default(),
            case,
        })
        .collect();
    Ok(Json(listed))
}

/// Longest archive search text accepted.
const ARCHIVE_QUERY_MAX_CHARS: usize = 200;

time::serde::format_description!(iso_date, Date, "[year]-[month]-[day]");

#[derive(Deserialize)]
struct ArchiveQuery {
    #[serde(default)]
    q: String,
    #[serde(default, with = "iso_date::option")]
    since: Option<Date>,
    #[serde(default, with = "iso_date::option")]
    until: Option<Date>,
}

#[derive(Serialize)]
struct ListedArchive {
    #[serde(flatten)]
    case: ArchivedCase,
    team_name: String,
}

/// Archived cases of the teams the user may view, filtered by text and closing date.
async fn archives(
    State(state): State<AppState>,
    user: CurrentUser,
    Query(query): Query<ArchiveQuery>,
) -> ApiResult<Json<Vec<ListedArchive>>> {
    user.require(&state, Action::ViewPortal, Scope::Platform)
        .await?;

    if query.q.chars().count() > ARCHIVE_QUERY_MAX_CHARS {
        return Err(ApiError::BadRequest("invalid_query"));
    }

    let mut conn = basile_store::acquire(&state.pool).await?;
    let visible: HashMap<Uuid, String> = teams::list(&mut conn)
        .await?
        .iter()
        .filter(|team| policy::can(&user.principal, Action::ViewTeam, Scope::Team(team.id.0)))
        .map(|team| (team.id.0, team.name.to_string()))
        .collect();
    let ids: Vec<Uuid> = visible.keys().copied().collect();

    let since = query.since.map(|day| day.midnight().assume_utc());

    // `until` is a date, so the exclusive bound is the next midnight.
    let until = query
        .until
        .map(|day| day.midnight().assume_utc() + time::Duration::days(1));

    let cases =
        cases::search_archived(&mut conn, &ids, query.q.trim(), since, until, LIST_LIMIT).await?;

    let listed = cases
        .into_iter()
        .map(|case| ListedArchive {
            team_name: visible[&case.team_id].clone(),
            case,
        })
        .collect();

    Ok(Json(listed))
}

/// A case summary with its team's name, so the client needs no team lookup it may not be
/// allowed to make.
#[derive(Serialize)]
struct ListedCase {
    #[serde(flatten)]
    case: CaseSummary,
    team_name: String,
}

/// The case and its team, 404 when unknown, 403 when `action` is denied on its team. A discovery
/// case has no team: whatever the `action`, it needs `ManagePlatform`, and its team is `None`.
async fn authorized_case(
    state: &AppState,
    user: &CurrentUser,
    conn: &mut PgConnection,
    id: Uuid,
    action: Action,
) -> ApiResult<(Case, Option<Uuid>)> {
    let case = cases::get(conn, id).await?.ok_or(ApiError::NotFound)?;
    let team_id = case.team_id.as_ref().map(|team| team.0);
    match team_id {
        Some(team_id) => user.require(state, action, Scope::Team(team_id)).await?,
        None => {
            user.require(state, Action::ManagePlatform, Scope::Platform)
                .await?
        }
    }
    Ok((case, team_id))
}

/// Payload keys a client may see, per step kind, as `run.rs` writes them. Anything else is
/// dropped, so raw tool output (which lives in `evidence.raw`) cannot reach a step view. The one
/// deliberate exceptions are `memory` text (`evidence_search` pages, redacted and at most
/// `search_max_chars`) and `brief` text (counts and masked log templates built by the reducer),
/// both shown to the same case audience. A refused plan's model text stays hidden.
fn visible_keys(kind: &str) -> &'static [&'static str] {
    match kind {
        "question" => &["text", "connectors", "map_empty"],
        "notice" => &["text"],
        "assistant" => &["content", "tool_calls"],
        "conclusion" => &["text", "unsupported"],
        "tool_result" => &["call_id", "name", "evidence_id", "raw_chars", "truncated"],
        "repeat" => &["call_id", "name", "evidence_id"],
        "rejected" => &["call_id", "name", "reason"],
        "tool_error" => &["call_id", "name", "message"],
        "memory" => &["call_id", "name", "text"],
        "plan" => &["plan", "refused"],
        "fetch" => &[
            "source",
            "tool",
            "arguments",
            "widening",
            "evidence_id",
            "cached",
            "error",
        ],
        "brief" => &["call_id", "name", "text", "evidence_ids", "limits"],
        _ => &[],
    }
}

fn step_view(step: &Step) -> Value {
    let mut view = serde_json::Map::new();
    if let Value::Object(payload) = &step.payload.0 {
        for key in visible_keys(&step.kind) {
            if let Some(value) = payload.get(*key) {
                view.insert((*key).to_string(), value.clone());
            }
        }
    }
    view.insert("seq".into(), json!(step.seq.0));
    view.insert("kind".into(), json!(&*step.kind));
    view.insert("created_at".into(), json!(step.created_at));
    Value::Object(view)
}

#[derive(Serialize)]
struct EvidenceView {
    id: i64,
    run_id: Uuid,
    source: String,
    tool: String,
    arguments: Value,
    #[serde(with = "time::serde::rfc3339")]
    collected_at: OffsetDateTime,
    raw_chars: i64,
    truncated: bool,
    compact: String,
    admission: String,
}

impl TryFrom<&Evidence> for EvidenceView {
    type Error = ApiError;

    fn try_from(e: &Evidence) -> ApiResult<Self> {
        Ok(Self {
            id: e
                .id
                .0
                .ok_or_else(|| ApiError::Internal(anyhow::anyhow!("evidence row without id")))?,
            run_id: e.run_id.0,
            source: e.source.to_string(),
            tool: e.tool.to_string(),
            arguments: e.arguments.0.clone(),
            collected_at: e.collected_at.0,
            raw_chars: e.raw_chars.0,
            truncated: e.truncated.0,
            compact: e.compact.0.clone(),
            admission: e.admission.to_string(),
        })
    }
}

async fn run_view(conn: &mut PgConnection, run: &Run) -> ApiResult<Value> {
    let steps: Vec<Value> = cases::steps_after(conn, run.id.0, -1)
        .await?
        .iter()
        .map(step_view)
        .collect();
    Ok(json!({
        "id": run.id.0,
        "status": &*run.status,
        "used": run.used.0,
        "budget": run.budget.0,
        "conclusion": run.conclusion.as_ref().map(|c| &c.0),
        "unsupported_citations": run.unsupported_citations.as_ref().map(|u| &u.0),
        "created_at": run.created_at,
        "steps": steps,
    }))
}

/// The lead badge: `value` is null when not estimable; `reasons`/`raise` list the caps.
fn confidence_view(c: Option<&Confidence>) -> Value {
    match c {
        Some(Confidence::Percent { value, caps }) => json!({
            "value": value,
            "reasons": caps.iter().map(|c| c.reason()).collect::<Vec<_>>(),
            "raise": caps.iter().map(|c| c.raise()).collect::<Vec<_>>(),
        }),
        _ => json!({ "value": null, "reasons": [], "raise": [] }),
    }
}

async fn detail(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let mut conn = basile_store::acquire(&state.pool).await?;
    let (case, team_id) = authorized_case(&state, &user, &mut conn, id, Action::ViewTeam).await?;
    let mut runs = Vec::new();
    for run in cases::runs_for_case(&mut conn, id).await? {
        runs.push(run_view(&mut conn, &run).await?);
    }
    let evidence = cases::evidence_summaries_for_case(&mut conn, id).await?;
    let snap = snapshot(&mut conn, id).await.map_err(ApiError::Internal)?;
    let lead_views: Vec<Value> = snap
        .leads
        .iter()
        .map(|lead| {
            let lead_id = lead.id.0.unwrap_or_default();
            let score = snap.assessment.scores.get(&lead_id);
            let links: Vec<Value> = snap
                .links
                .iter()
                .filter(|k| k.lead_id.0 == lead_id)
                .map(|k| {
                    json!({
                        "evidence_id": k.evidence_id.0,
                        "stance": &*k.stance,
                        "strength": &*k.strength,
                    })
                })
                .collect();
            json!({
                "id": lead_id,
                "title": &*lead.title,
                "status": &*lead.status,
                "origin": &*lead.origin,
                "reason": lead.reason.as_deref(),
                "level": score.map(|s| s.level.as_str()),
                "net": score.map(|s| s.net),
                "links": links,
                "confidence": confidence_view(snap.confidence.get(&lead_id)),
            })
        })
        .collect();
    // A discovery case has no team, no leads and no human controls.
    let rights = match team_id {
        Some(team) => {
            let is_author = case.created_by.0 == user.user_id;
            json!({
                "act": policy::can(&user.principal, Action::RunTool, Scope::Team(team)),
                "close": policy::can(
                    &user.principal,
                    Action::CloseCase,
                    Scope::Case { team, is_author },
                ),
            })
        }
        None => json!({ "act": false, "close": false }),
    };
    Ok(Json(json!({
        "case": {
            "id": case.id.0,
            "team_id": team_id,
            "kind": &*case.kind,
            "question": case.question.0,
            "status": &*case.status,
            "created_at": case.created_at,
            "retained_lead_id": case.retained_lead_id.as_ref().map(|r| r.0),
            "closed_at": case.closed_at,
        },
        "runs": runs,
        "evidence": evidence,
        "leads": lead_views,
        "ambiguous": snap.assessment.ambiguous.map(|(a, b)| [a, b]),
        "rights": rights,
    })))
}

/// One evidence row, the only place the stored raw output and its hash are returned.
async fn evidence(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let mut conn = basile_store::acquire(&state.pool).await?;
    let row = cases::get_evidence(&mut conn, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    authorized_case(&state, &user, &mut conn, row.case_id.0, Action::ViewTeam).await?;
    let mut view = json!(EvidenceView::try_from(&row)?);
    view["raw"] = json!(row.raw.0);
    view["raw_sha256"] = json!(&*row.raw_sha256);
    Ok(Json(view))
}

struct Tail {
    state: AppState,
    run_id: Uuid,
    last: i32,
    queue: VecDeque<Step>,
    ended: bool,
    deadline: Instant,
}

async fn poll(tail: &Tail) -> Option<(Run, Vec<Step>)> {
    let mut conn = basile_store::acquire(&tail.state.pool).await.ok()?;
    let run = cases::get_run(&mut conn, tail.run_id).await.ok()??;
    let steps = cases::steps_after(&mut conn, tail.run_id, tail.last)
        .await
        .ok()?;
    Some((run, steps))
}

/// Next step, or the closing `end` event, or `None` once the stream is over. The status is read
/// before the steps, so a terminal status with no newer step proves everything was sent.
async fn next_event(mut tail: Tail) -> Option<(Result<Event, Infallible>, Tail)> {
    loop {
        if let Some(step) = tail.queue.pop_front() {
            tail.last = step.seq.0;
            let event = Event::default()
                .id(step.seq.0.to_string())
                .json_data(step_view(&step))
                .ok()?;
            return Some((Ok(event), tail));
        }
        if tail.ended || Instant::now() >= tail.deadline {
            return None;
        }
        let Some((run, steps)) = poll(&tail).await else {
            tracing::warn!(run = %tail.run_id, "step stream ended on a database error");
            return None;
        };
        if !steps.is_empty() {
            tail.queue.extend(steps);
        } else if RunStatus::parse(&run.status).is_none_or(RunStatus::is_terminal) {
            tail.ended = true;
            return Some((Ok(Event::default().event("end").data("end")), tail));
        } else {
            tokio::time::sleep(POLL).await;
        }
    }
}

#[derive(Deserialize)]
struct EventsQuery {
    run: Option<Uuid>,
}

/// Server-sent step stream of one run: `?run=` must belong to the case (stream confusion), else
/// the latest. The event id is the step `seq`, so `Last-Event-ID` resumes.
async fn events(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Query(query): Query<EventsQuery>,
    headers: HeaderMap,
) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    let mut conn = basile_store::acquire(&state.pool).await?;
    authorized_case(&state, &user, &mut conn, id, Action::ViewTeam).await?;
    let run = match query.run {
        Some(run_id) => cases::get_run(&mut conn, run_id)
            .await?
            .filter(|run| run.case_id.0 == id),
        None => cases::run_for_case(&mut conn, id).await?,
    }
    .ok_or(ApiError::NotFound)?;
    drop(conn);
    let last = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<i32>().ok())
        .unwrap_or(-1);
    let tail = Tail {
        state,
        run_id: run.id.0,
        last,
        queue: VecDeque::new(),
        ended: false,
        deadline: Instant::now() + STREAM_MAX,
    };
    Ok(Sse::new(stream::unfold(tail, next_event)).keep_alive(KeepAlive::default()))
}

async fn cancel(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let mut tx = basile_store::begin(&state.pool).await?;
    authorized_case(&state, &user, &mut tx, id, Action::RunTool).await?;
    let run = cases::run_for_case(&mut tx, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if !cases::request_cancel(&mut tx, run.id.0).await? {
        return Err(ApiError::Conflict("already_finished"));
    }
    audit::record(
        &mut tx,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action: AuditAction::RunCancel,
            target: &id.to_string(),
            outcome: Outcome::Ok,
            details: json!({}),
        },
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Delete a case, platform admins only: a missing case is 404, a denial is 403 and audited, a
/// case whose latest run is not terminal is 409 `run_in_progress`.
async fn remove(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let mut tx = basile_store::begin(&state.pool).await?;
    authorized_case(&state, &user, &mut tx, id, Action::DeleteCase).await?;
    if cases::run_for_case(&mut tx, id)
        .await?
        .is_some_and(|run| RunStatus::parse(&run.status).is_none_or(|s| !s.is_terminal()))
    {
        return Err(ApiError::Conflict("run_in_progress"));
    }
    if !cases::delete(&mut tx, id).await? {
        return Err(ApiError::NotFound);
    }
    audit::record(
        &mut tx,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action: AuditAction::CaseDeleted,
            target: &id.to_string(),
            outcome: Outcome::Ok,
            details: json!({}),
        },
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

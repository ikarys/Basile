//! Cases, their agent runs, the append-only step log and collected evidence.

use basile_domain::investigation::CaseStatus;
use basile_domain::run::{RunStatus, Used};
use rango::prelude::*;
use serde::Serialize;
use serde_json::Value;
use sqlx::{Connection, PgConnection};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::db;
pub use crate::models::{Case, Evidence, Run, RunStep as Step};

/// A case with the status of its latest run, for listings.
#[derive(Clone, Debug, Serialize)]
pub struct CaseSummary {
    pub id: Uuid,
    /// `None` for discovery cases.
    pub team_id: Option<Uuid>,
    pub question: String,
    pub status: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub run_status: Option<String>,
}

/// Postgres text and jsonb reject NUL. Hostile tool output and model text can carry it, so every
/// insert in this module goes through these two before binding.
pub fn scrub(text: &str) -> String {
    text.replace('\0', "\u{fffd}")
}

fn scrub_json(value: Value) -> Value {
    match value {
        Value::String(s) => Value::String(scrub(&s)),
        Value::Array(items) => Value::Array(items.into_iter().map(scrub_json).collect()),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (scrub(&k), scrub_json(v)))
                .collect(),
        ),
        other => other,
    }
}

/// Evidence to store. The caller redacts and caps `raw` first; `raw_sha256` is the hash of that
/// stored content.
#[derive(Clone, Debug)]
pub struct NewEvidence {
    pub case_id: Uuid,
    pub run_id: Uuid,
    pub source: String,
    pub tool: String,
    pub arguments: Value,
    pub raw: String,
    pub raw_sha256: String,
    pub raw_chars: i64,
    pub truncated: bool,
    pub compact: String,
    pub admission: String,
    /// See `Evidence::via_unverified`.
    pub via_unverified: bool,
}

/// Open a case and queue its run in one transaction. Step 0 is the `question` step.
/// `toolset` is the run's tool snapshot; it is never recomputed afterwards.
#[allow(clippy::too_many_arguments)] // one row's worth of independent inputs; a struct would only rename them
pub async fn create(
    conn: &mut PgConnection,
    team_id: Uuid,
    question: &str,
    connectors: &[String],
    utc_offset: Option<i16>,
    created_by: Uuid,
    toolset: Value,
    budget: Value,
    map: &str,
    chat: bool,
) -> Result<(Case, Run)> {
    let mut tx = conn.begin().await.map_err(db)?;
    let case = raw::<_, Case>(
        &mut *tx,
        "INSERT INTO \"case\" (id, team_id, question, created_by, created_at) \
         VALUES ($1, $2, $3, $4, now()) RETURNING *",
        vec![
            SqlValue::Uuid(Uuid::new_v4()),
            SqlValue::Uuid(team_id),
            SqlValue::Text(question.to_string()),
            SqlValue::Uuid(created_by),
        ],
    )
    .await?
    .into_iter()
    .next()
    .ok_or_else(|| Error::abort("case insert returned no row"))?;
    let run = insert_run(
        &mut tx,
        case.id.0,
        question,
        connectors,
        utc_offset,
        toolset,
        budget,
        map,
        "",
        chat,
        Some(created_by),
    )
    .await?;
    tx.commit().await.map_err(db)?;
    Ok((case, run))
}

/// Open a platform-wide discovery case (no team, empty map) and queue its run. `requested_by`
/// is the person who started it, `None` for a scheduled one.
pub async fn create_discovery(
    conn: &mut PgConnection,
    question: &str,
    connectors: &[String],
    created_by: Uuid,
    toolset: Value,
    budget: Value,
    requested_by: Option<Uuid>,
) -> Result<(Case, Run)> {
    let mut tx = conn.begin().await.map_err(db)?;
    let case = raw::<_, Case>(
        &mut *tx,
        "INSERT INTO \"case\" (id, kind, question, created_by, created_at) \
         VALUES ($1, 'discovery', $2, $3, now()) RETURNING *",
        vec![
            SqlValue::Uuid(Uuid::new_v4()),
            SqlValue::Text(question.to_string()),
            SqlValue::Uuid(created_by),
        ],
    )
    .await?
    .into_iter()
    .next()
    .ok_or_else(|| Error::abort("case insert returned no row"))?;
    let run = insert_run(
        &mut tx,
        case.id.0,
        question,
        connectors,
        None,
        toolset,
        budget,
        "",
        "",
        false,
        requested_by,
    )
    .await?;
    tx.commit().await.map_err(db)?;
    Ok((case, run))
}

/// Insert a queued run and its `question` step 0. `map` and `leads` are the rendered environment
/// map and lead board frozen for this run; each is stored only when non-empty. `chat` marks a
/// chat turn: the tool loop without a plan or a broad fetch. `requested_by` is the person whose
/// own source connections the run may use; background runs leave it `None`.
#[allow(clippy::too_many_arguments)] // one row's worth of independent inputs; a struct would only rename them
async fn insert_run(
    conn: &mut PgConnection,
    case_id: Uuid,
    question: &str,
    connectors: &[String],
    utc_offset: Option<i16>,
    toolset: Value,
    budget: Value,
    map: &str,
    leads: &str,
    chat: bool,
    requested_by: Option<Uuid>,
) -> Result<Run> {
    let used = serde_json::to_value(Used::default()).map_err(|e| Error::abort(e.to_string()))?;
    let run = raw::<_, Run>(
        &mut *conn,
        "INSERT INTO run \
         (id, case_id, status, toolset, budget, used, requested_by, created_at, updated_at) \
         VALUES ($1, $2, 'queued', $3, $4, $5, $6, now(), now()) RETURNING *",
        vec![
            SqlValue::Uuid(Uuid::new_v4()),
            SqlValue::Uuid(case_id),
            SqlValue::Json(toolset),
            SqlValue::Json(budget),
            SqlValue::Json(used),
            requested_by.map_or(SqlValue::NullUuid, SqlValue::Uuid),
        ],
    )
    .await?
    .into_iter()
    .next()
    .ok_or_else(|| Error::abort("run insert returned no row"))?;
    let asked_at = basile_domain::rfc3339_secs(OffsetDateTime::now_utc());
    let mut payload =
        serde_json::json!({ "text": question, "connectors": connectors, "asked_at": asked_at });
    if let Some(offset) = utc_offset {
        payload["utc_offset"] = Value::from(offset);
    }
    if chat {
        payload["chat"] = Value::Bool(true);
    }
    if !map.is_empty() {
        payload["map"] = Value::String(map.to_string());
    } else if !connectors.is_empty() {
        payload["map_empty"] = Value::Bool(true);
    }
    if !leads.is_empty() {
        payload["leads"] = Value::String(leads.to_string());
    }
    sqlx::query(
        "INSERT INTO run_step (run_id, seq, kind, payload, created_at) \
         VALUES ($1, 0, 'question', $2, now())",
    )
    .bind(run.id.0)
    .bind(payload)
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    Ok(run)
}

/// Append `text` to the question of a run. Meant for the transaction that inserted the run, before its job is queued,
/// so the worker never sees a half-built question.
pub async fn append_question(conn: &mut PgConnection, run_id: Uuid, text: &str) -> Result<()> {
    sqlx::query(
        "UPDATE run_step
        SET payload = jsonb_set(payload, '{text}', to_jsonb((payload ->> 'text') || $2))
        WHERE run_id = $1
          AND seq = 0
          AND kind = 'question'",
    )
    .bind(run_id)
    .bind(text)
    .execute(conn)
    .await
    .map_err(db)?;

    Ok(())
}

/// Result of [`add_run`].
#[derive(Debug)]
#[allow(clippy::large_enum_variant)] // a short-lived return value; boxing would only burden callers
pub enum AddRun {
    Added(Run),
    /// The latest run is not finished; a case has one active turn at a time.
    Busy,
    /// The case is no longer open; a closed case takes no new turn.
    Closed,
}

/// Queue a follow-up run on a case, inside the caller's transaction so the caller can enqueue
/// its job and audit atomically. The case row lock serializes concurrent follow-ups: without it
/// two requests could both see a finished latest run and both insert. `chat` marks a chat turn:
/// the tool loop without a plan or a broad fetch. `requested_by` as in `insert_run`.
#[allow(clippy::too_many_arguments)] // one row's worth of independent inputs; a struct would only rename them
pub async fn add_run(
    conn: &mut PgConnection,
    case_id: Uuid,
    question: &str,
    connectors: &[String],
    utc_offset: Option<i16>,
    toolset: Value,
    budget: Value,
    map: &str,
    leads: &str,
    chat: bool,
    requested_by: Option<Uuid>,
) -> Result<AddRun> {
    let case = lock(conn, case_id)
        .await?
        .ok_or_else(|| Error::abort("case not found"))?;
    if &*case.status != CaseStatus::Open.as_str() {
        return Ok(AddRun::Closed);
    }
    let busy = run_for_case(conn, case_id)
        .await?
        .is_some_and(|r| RunStatus::parse(&r.status).is_none_or(|s| !s.is_terminal()));
    if busy {
        return Ok(AddRun::Busy);
    }
    Ok(AddRun::Added(
        insert_run(
            conn,
            case_id,
            question,
            connectors,
            utc_offset,
            toolset,
            budget,
            map,
            leads,
            chat,
            requested_by,
        )
        .await?,
    ))
}

/// A case by id, locked until the transaction ends.
pub async fn lock(conn: &mut PgConnection, case_id: Uuid) -> Result<Option<Case>> {
    let rows = raw::<_, Case>(
        conn,
        "SELECT * FROM \"case\" WHERE id = $1 FOR UPDATE",
        vec![SqlValue::Uuid(case_id)],
    )
    .await?;
    Ok(rows.into_iter().next())
}

/// Move a case to `status`. Closing records who and when, and the retained lead if any; opening
/// clears all three; archiving keeps them.
pub async fn set_status(
    conn: &mut PgConnection,
    case_id: Uuid,
    status: CaseStatus,
    retained: Option<i64>,
    by: Option<Uuid>,
) -> Result<()> {
    let (retained, by) = if status == CaseStatus::Open {
        (None, None)
    } else {
        (retained, by)
    };

    sqlx::query(
        r#"
            UPDATE "case"
            SET status = $2,
                retained_lead_id = CASE
                    WHEN $2 = 'open' THEN NULL
                    WHEN $2 = 'archived' THEN retained_lead_id
                    ELSE $3
                END,
                closed_by = CASE
                    WHEN $2 = 'open' THEN NULL
                    WHEN $2 = 'archived' THEN closed_by
                    ELSE $4
                END,
                closed_at = CASE
                    WHEN $2 = 'open' THEN NULL
                    WHEN $2 = 'archived' THEN closed_at
                    ELSE now()
                END
            WHERE id = $1
        "#,
    )
    .bind(case_id)
    .bind(status.as_str())
    .bind(retained)
    .bind(by)
    .execute(&mut *conn)
    .await
    .map(|_| ())
    .map_err(db)
}

/// Admit or reject one evidence row. Admitting clears the reason and who; rejecting records them.
pub async fn set_admission(
    conn: &mut PgConnection,
    evidence_id: i64,
    admitted: bool,
    reason: Option<&str>,
    by: Option<Uuid>,
) -> Result<()> {
    let (admission, reason, by) = if admitted {
        ("admitted", None, None)
    } else {
        ("rejected", reason.map(scrub), by)
    };
    sqlx::query(
        "UPDATE evidence SET admission = $2, admission_reason = $3, admission_by = $4 \
         WHERE id = $1",
    )
    .bind(evidence_id)
    .bind(admission)
    .bind(reason)
    .bind(by)
    .execute(&mut *conn)
    .await
    .map(|_| ())
    .map_err(db)
}

/// All runs of a case, oldest first.
pub async fn runs_for_case(conn: &mut PgConnection, case_id: Uuid) -> Result<Vec<Run>> {
    raw::<_, Run>(
        conn,
        "SELECT * FROM run WHERE case_id = $1 ORDER BY created_at, id",
        vec![SqlValue::Uuid(case_id)],
    )
    .await
}

/// A case by id.
pub async fn get(conn: &mut PgConnection, id: Uuid) -> Result<Option<Case>> {
    rango::get::<_, Case>(conn, &SqlValue::Uuid(id)).await
}

/// Delete a case; its runs, steps, evidence and leads cascade, proposals and alerts keep a
/// `NULL` reference.
pub async fn delete(conn: &mut PgConnection, id: Uuid) -> Result<bool> {
    let done = sqlx::query("DELETE FROM \"case\" WHERE id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    Ok(done.rows_affected() == 1)
}

type SummaryRow = (
    Uuid,
    Option<Uuid>,
    String,
    String,
    OffsetDateTime,
    Option<String>,
);

const SUMMARY_COLUMNS: &str = "c.id, c.team_id, c.question, c.status, c.created_at, \
     (SELECT r.status FROM run r WHERE r.case_id = c.id \
      ORDER BY r.created_at DESC, r.id DESC LIMIT 1)";

fn summary(row: SummaryRow) -> CaseSummary {
    let (id, team_id, question, status, created_at, run_status) = row;
    CaseSummary {
        id,
        team_id,
        question,
        status,
        created_at,
        run_status,
    }
}

/// Cases of the given teams, newest first, at most `limit`.
pub async fn list_for_teams(
    conn: &mut PgConnection,
    team_ids: &[Uuid],
    limit: i64,
) -> Result<Vec<CaseSummary>> {
    let rows = sqlx::query_as::<_, SummaryRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {SUMMARY_COLUMNS} FROM \"case\" c WHERE c.team_id = ANY($1) \
         AND c.status <> 'archived' ORDER BY c.created_at DESC, c.id LIMIT $2"
    )))
    .bind(team_ids)
    .bind(limit)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    Ok(rows.into_iter().map(summary).collect())
}

/// Discovery cases, newest first.
pub async fn list_discoveries(conn: &mut PgConnection) -> Result<Vec<CaseSummary>> {
    let rows = sqlx::query_as::<_, SummaryRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {SUMMARY_COLUMNS} FROM \"case\" c WHERE c.kind = 'discovery' \
         ORDER BY c.created_at DESC, c.id"
    )))
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    Ok(rows.into_iter().map(summary).collect())
}

/// Whether no discovery started within the last `hours`. Every server replica runs the
/// scheduler, so in a transaction this first takes a lock that makes concurrent callers check
/// one after the other; the winner's new case is then visible to the others.
pub async fn discovery_due(conn: &mut PgConnection, hours: u32) -> Result<bool> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('scheduled_discovery'))")
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    sqlx::query_scalar(
        "SELECT NOT EXISTS (SELECT 1 FROM \"case\" WHERE kind = 'discovery' \
         AND created_at > now() - make_interval(hours => $1))",
    )
    .bind(i32::try_from(hours).unwrap_or(i32::MAX))
    .fetch_one(&mut *conn)
    .await
    .map_err(db)
}

/// The latest run of a case.
pub async fn run_for_case(conn: &mut PgConnection, case_id: Uuid) -> Result<Option<Run>> {
    let rows = raw::<_, Run>(
        conn,
        "SELECT * FROM run WHERE case_id = $1 ORDER BY created_at DESC, id DESC LIMIT 1",
        vec![SqlValue::Uuid(case_id)],
    )
    .await?;
    Ok(rows.into_iter().next())
}

/// Hand a run to the component of kind `component` instead of the case's own.
pub async fn set_component(conn: &mut PgConnection, run_id: Uuid, component: &str) -> Result<()> {
    sqlx::query("UPDATE run SET component = $2 WHERE id = $1")
        .bind(run_id)
        .bind(component)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    Ok(())
}

/// A run by id.
pub async fn get_run(conn: &mut PgConnection, run_id: Uuid) -> Result<Option<Run>> {
    rango::get::<_, Run>(conn, &SqlValue::Uuid(run_id)).await
}

/// Append a step and return its `seq`. A primary-key collision means two workers wrote the same
/// run; it is an error for the caller to surface, since one worker owns a run through its lease.
pub async fn append_step(
    conn: &mut PgConnection,
    run_id: Uuid,
    kind: &str,
    payload: Value,
) -> Result<i32> {
    sqlx::query_scalar::<_, i32>(
        "INSERT INTO run_step (run_id, seq, kind, payload, created_at) \
         SELECT $1, COALESCE(MAX(seq), -1) + 1, $2, $3, now() FROM run_step WHERE run_id = $1 \
         RETURNING seq",
    )
    .bind(run_id)
    .bind(kind)
    .bind(scrub_json(payload))
    .fetch_one(&mut *conn)
    .await
    .map_err(db)
}

/// Steps of a run with `seq` greater than `after_seq`, in order. Pass -1 for all.
pub async fn steps_after(
    conn: &mut PgConnection,
    run_id: Uuid,
    after_seq: i32,
) -> Result<Vec<Step>> {
    raw::<_, Step>(
        conn,
        "SELECT * FROM run_step WHERE run_id = $1 AND seq > $2 ORDER BY seq",
        vec![SqlValue::Uuid(run_id), SqlValue::Int(after_seq)],
    )
    .await
}

/// Set a run's status and what it consumed so far, plus its outcome fields. A terminal run is
/// frozen: returns false, and nothing is written, when the run is already terminal or missing.
pub async fn set_run_state(
    conn: &mut PgConnection,
    run_id: Uuid,
    status: RunStatus,
    used: Value,
    conclusion: Option<&str>,
    unsupported: Option<&[i64]>,
    error: Option<&str>,
) -> Result<bool> {
    let changed = sqlx::query(
        "UPDATE run SET status = $2, used = $3, conclusion = $4, unsupported_citations = $5, \
         error = $6, updated_at = now() WHERE id = $1 \
         AND status NOT IN ('succeeded', 'failed', 'cancelled', 'budget_exhausted')",
    )
    .bind(run_id)
    .bind(status.as_str())
    .bind(used)
    .bind(conclusion.map(scrub))
    .bind(unsupported.map(|ids| serde_json::json!(ids)))
    .bind(error)
    .execute(&mut *conn)
    .await
    .map_err(db)?
    .rows_affected();
    Ok(changed > 0)
}

/// Ask a run to stop. A queued run ends at once (no worker may be free to notice); a running
/// one stops at its next check. False when the run is already terminal.
pub async fn request_cancel(conn: &mut PgConnection, run_id: Uuid) -> Result<bool> {
    let changed = sqlx::query(
        "UPDATE run SET cancel_requested = true, updated_at = now(), \
         status = CASE WHEN status = 'queued' THEN 'cancelled' ELSE status END \
         WHERE id = $1 AND status IN ('queued', 'running')",
    )
    .bind(run_id)
    .execute(&mut *conn)
    .await
    .map_err(db)?
    .rows_affected();
    Ok(changed > 0)
}

/// Store evidence collected by the agent and return its id.
pub async fn add_evidence(conn: &mut PgConnection, e: NewEvidence) -> Result<i64> {
    sqlx::query_scalar::<_, i64>(
        "INSERT INTO evidence (case_id, run_id, source, tool, arguments, collected_at, collector, \
         raw, raw_sha256, raw_chars, truncated, compact, admission, via_unverified) \
         VALUES ($1, $2, $3, $4, $5, now(), 'agent', $6, $7, $8, $9, $10, $11, $12) RETURNING id",
    )
    .bind(e.case_id)
    .bind(e.run_id)
    .bind(e.source)
    .bind(e.tool)
    .bind(scrub_json(e.arguments))
    .bind(scrub(&e.raw))
    .bind(e.raw_sha256)
    .bind(e.raw_chars)
    .bind(e.truncated)
    .bind(scrub(&e.compact))
    .bind(e.admission)
    .bind(e.via_unverified)
    .fetch_one(&mut *conn)
    .await
    .map_err(db)
}

/// All evidence of a case, oldest first.
pub async fn evidence_for_case(conn: &mut PgConnection, case_id: Uuid) -> Result<Vec<Evidence>> {
    raw::<_, Evidence>(
        conn,
        "SELECT * FROM evidence WHERE case_id = $1 ORDER BY id",
        vec![SqlValue::Uuid(case_id)],
    )
    .await
}

/// The case's evidence with an id above `after`, oldest first.
pub async fn evidence_after(
    conn: &mut PgConnection,
    case_id: Uuid,
    after: i64,
) -> Result<Vec<Evidence>> {
    raw::<_, Evidence>(
        conn,
        "SELECT * FROM evidence WHERE case_id = $1 AND id > $2 ORDER BY id",
        vec![SqlValue::Uuid(case_id), SqlValue::BigInt(after)],
    )
    .await
}

/// Evidence without its raw text, for the case page.
#[derive(Clone, Debug, Serialize)]
pub struct EvidenceSummary {
    pub id: i64,
    pub run_id: Uuid,
    pub source: String,
    pub tool: String,
    pub arguments: Value,
    #[serde(with = "time::serde::rfc3339")]
    pub collected_at: OffsetDateTime,
    pub raw_chars: i64,
    pub truncated: bool,
    pub compact: String,
    pub admission: String,
}

/// Evidence summaries for the model's context and the case page.
pub async fn evidence_summaries_for_case(
    conn: &mut PgConnection,
    case_id: Uuid,
) -> Result<Vec<EvidenceSummary>> {
    let rows = sqlx::query_as::<_, (
        i64,
        Uuid,
        String,
        String,
        Value,
        OffsetDateTime,
        i64,
        bool,
        String,
        String,
    )>(
        "SELECT id, run_id, source, tool, arguments, collected_at, raw_chars, truncated, compact, admission \
         FROM evidence WHERE case_id = $1 ORDER BY id"
    )
    .bind(case_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    Ok(rows
        .into_iter()
        .map(
            |(
                id,
                run_id,
                source,
                tool,
                arguments,
                collected_at,
                raw_chars,
                truncated,
                compact,
                admission,
            )| {
                EvidenceSummary {
                    id,
                    run_id,
                    source,
                    tool,
                    arguments,
                    collected_at,
                    raw_chars,
                    truncated,
                    compact,
                    admission,
                }
            },
        )
        .collect())
}

/// Id of the evidence an identical call already produced in this run, if any.
pub async fn repeated_call(
    conn: &mut PgConnection,
    case_id: Uuid,
    run_id: Uuid,
    source: &str,
    tool: &str,
    arguments: &Value,
) -> Result<Option<i64>> {
    sqlx::query_scalar::<_, i64>(
        "SELECT id FROM evidence WHERE case_id = $1 AND run_id = $2 AND source = $3 AND tool = $4 \
         AND arguments = $5 ORDER BY id LIMIT 1",
    )
    .bind(case_id)
    .bind(run_id)
    .bind(source)
    .bind(tool)
    .bind(scrub_json(arguments.clone()))
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)
}

/// One evidence row by id.
pub async fn get_evidence(conn: &mut PgConnection, id: i64) -> Result<Option<Evidence>> {
    let rows = raw::<_, Evidence>(
        conn,
        "SELECT * FROM evidence WHERE id = $1",
        vec![SqlValue::BigInt(id)],
    )
    .await?;
    Ok(rows.into_iter().next())
}

/// Ids of the admitted evidence of one case, the only ones a citation may reference.
pub async fn admitted_ids(conn: &mut PgConnection, case_id: Uuid) -> Result<Vec<i64>> {
    sqlx::query_scalar::<_, i64>(
        "SELECT id FROM evidence WHERE case_id = $1 AND admission = 'admitted' ORDER BY id",
    )
    .bind(case_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)
}

/// Distinct sources whose tool calls failed in any run of the case, so a confidence estimate
/// can say a source was down instead of silent.
pub async fn failed_sources(conn: &mut PgConnection, case_id: Uuid) -> Result<Vec<String>> {
    sqlx::query_scalar::<_, String>(
        "SELECT DISTINCT s.payload->>'source' FROM run_step s JOIN run r ON r.id = s.run_id \
         WHERE r.case_id = $1 AND s.kind = 'tool_error' AND s.payload->>'source' IS NOT NULL \
         ORDER BY 1",
    )
    .bind(case_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)
}

/// A closed case that has been archived; `retained_lead` is the lead title, not an id.
#[derive(Clone, Debug, Serialize)]
pub struct ArchivedCase {
    pub id: Uuid,
    pub team_id: Uuid,
    pub question: String,
    #[serde(with = "time::serde::rfc3339::option")]
    pub closed_at: Option<OffsetDateTime>,
    pub retained_lead: Option<String>,
}

/// Search archived cases for the given teams, optionally filtered by text and closed_at range.
pub async fn search_archived(
    conn: &mut PgConnection,
    team_ids: &[Uuid],
    query: &str,
    since: Option<OffsetDateTime>,
    until: Option<OffsetDateTime>,
    limit: i64,
) -> Result<Vec<ArchivedCase>> {
    let trimmed = query.trim();
    let pattern = (!trimmed.is_empty()).then(|| crate::map::like_escape(trimmed));

    let rows = sqlx::query_as::<_, (Uuid, Uuid, String, Option<OffsetDateTime>, Option<String>)>(
        r#"
            SELECT c.id, c.team_id, c.question, c.closed_at,
                   (SELECT l.title FROM lead l WHERE l.case_id = c.id AND l.id = c.retained_lead_id)
            FROM "case" c
            WHERE c.status = 'archived'
              AND c.team_id = ANY($1)
              AND (
                  $2::text IS NULL
                  OR c.question ILIKE '%' || $2 || '%' ESCAPE '\'
                  OR EXISTS (
                      SELECT 1
                      FROM lead l
                      WHERE l.case_id = c.id
                        AND l.title ILIKE '%' || $2 || '%' ESCAPE '\'
                  )
              )
              AND ($3::timestamptz IS NULL OR c.closed_at >= $3)
              AND ($4::timestamptz IS NULL OR c.closed_at < $4)
            ORDER BY c.closed_at DESC NULLS LAST, c.id DESC
            LIMIT $5
        "#,
    )
    .bind(team_ids)
    .bind(pattern)
    .bind(since)
    .bind(until)
    .bind(limit)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;

    Ok(rows
        .into_iter()
        .map(
            |(id, team_id, question, closed_at, retained_lead)| ArchivedCase {
                id,
                team_id,
                question,
                closed_at,
                retained_lead,
            },
        )
        .collect())
}

/// Archive closed team cases older than `closed_before`, preserving their closing record.
pub async fn archive_stale(
    conn: &mut PgConnection,
    closed_before: OffsetDateTime,
) -> Result<Vec<Uuid>> {
    let rows = sqlx::query_as::<_, (Uuid,)>(
        r#"
            UPDATE "case"
            SET status = 'archived'
            WHERE team_id IS NOT NULL
              AND status IN ('solved', 'unsolved', 'cold')
              AND closed_at < $1
            RETURNING id
        "#,
    )
    .bind(closed_before)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;

    Ok(rows.into_iter().map(|(id,)| id).collect())
}
/// Input of [`open_alert`].
pub struct NewAlertCase<'a> {
    pub team_id: Uuid,
    pub group_key: &'a str,
    pub question: &'a str,
    pub connectors: &'a [String],
    pub created_by: Uuid,
    pub toolset: Value,
    pub budget: Value,
    pub map: &'a str,
}

/// Result of [`open_alert`].
#[derive(Debug)]
#[allow(clippy::large_enum_variant)] // a short-lived return value; boxing would only burden callers
pub enum AlertCase {
    /// A new case and its first run.
    Opened(Case, Run),
    /// The group's open case got a new run.
    FollowUp(Uuid, Run),
    /// The group's open case is still running; the alerts are only recorded.
    Busy(Uuid),
}

/// Open the group's alert case, or queue a run on the open one. Runs in the caller's
/// transaction; the partial unique index on open alert groups makes two concurrent
/// notifications of one group end on the same case.
pub async fn open_alert(conn: &mut PgConnection, new: NewAlertCase<'_>) -> Result<AlertCase> {
    let question = scrub(new.question);
    let group_key = scrub(new.group_key);

    let inserted = raw::<_, Case>(
        &mut *conn,
        r#"
            INSERT INTO "case" (id, team_id, kind, question, alert_group, created_by, created_at)
            VALUES ($1, $2, 'alert', $3, $4, $5, now())
            ON CONFLICT ("team_id", "alert_group")
            WHERE "status" = 'open' AND "alert_group" IS NOT NULL
            DO NOTHING
            RETURNING *
        "#,
        vec![
            SqlValue::Uuid(Uuid::new_v4()),
            SqlValue::Uuid(new.team_id),
            SqlValue::Text(question.clone()),
            SqlValue::Text(group_key.clone()),
            SqlValue::Uuid(new.created_by),
        ],
    )
    .await?;

    if let Some(case) = inserted.into_iter().next() {
        let run = insert_run(
            conn,
            case.id.0,
            &question,
            new.connectors,
            None,
            new.toolset,
            new.budget,
            new.map,
            "",
            false,
            None,
        )
        .await?;

        return Ok(AlertCase::Opened(case, run));
    }

    let case_id = sqlx::query_scalar::<_, Uuid>(
        r#"
            SELECT id
            FROM "case"
            WHERE team_id = $1 AND alert_group = $2 AND status = 'open'
        "#,
    )
    .bind(new.team_id)
    .bind(&group_key)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)?
    .ok_or_else(|| Error::abort("alert case vanished"))?;

    match add_run(
        conn,
        case_id,
        &question,
        new.connectors,
        None,
        new.toolset,
        new.budget,
        new.map,
        "",
        false,
        None,
    )
    .await?
    {
        AddRun::Added(run) => Ok(AlertCase::FollowUp(case_id, run)),
        AddRun::Busy => Ok(AlertCase::Busy(case_id)),
        AddRun::Closed => Err(Error::abort("alert case closed")),
    }
}

/// Aggregates of the runs created since `since`, per driving component; counts only, no content.
pub async fn component_stats(
    conn: &mut PgConnection,
    since: OffsetDateTime,
) -> Result<Vec<basile_domain::stats::ComponentStats>> {
    type Row = (String, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64);
    let rows: Vec<Row> = sqlx::query_as(
        r#"
            SELECT COALESCE(r.component, c.kind),
                   COUNT(*),
                   COUNT(*) FILTER (WHERE r.status = 'succeeded'),
                   COUNT(*) FILTER (WHERE r.status = 'failed'),
                   COUNT(*) FILTER (WHERE r.status = 'budget_exhausted'),
                   COUNT(*) FILTER (WHERE r.status = 'cancelled'),
                   COALESCE(AVG((r.used->>'tokens')::bigint) FILTER (WHERE r.status NOT IN ('queued', 'running')), 0)::bigint,
                   COALESCE(AVG((r.used->>'tool_calls')::bigint) FILTER (WHERE r.status NOT IN ('queued', 'running')), 0)::bigint,
                   COALESCE(SUM(s.results), 0)::bigint,
                   COALESCE(SUM(s.errors), 0)::bigint,
                   COALESCE(SUM(s.hits), 0)::bigint
            FROM "run" r
            JOIN "case" c ON c.id = r.case_id
            LEFT JOIN LATERAL (
                SELECT COUNT(*) FILTER (WHERE kind = 'tool_result') AS results,
                       COUNT(*) FILTER (WHERE kind = 'tool_error') AS errors,
                       COUNT(*) FILTER (WHERE kind = 'tool_result' AND payload ? 'cached_at') AS hits
                FROM "run_step" WHERE run_id = r.id
            ) s ON true
            WHERE r.created_at >= $1
            GROUP BY 1
            ORDER BY 1
        "#,
    )
    .bind(since)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    Ok(rows
        .into_iter()
        .map(|r| basile_domain::stats::ComponentStats {
            component: r.0,
            runs: r.1,
            succeeded: r.2,
            failed: r.3,
            budget_exhausted: r.4,
            cancelled: r.5,
            avg_tokens: r.6,
            avg_tool_calls: r.7,
            tool_results: r.8,
            tool_errors: r.9,
            cache_hits: r.10,
        })
        .collect())
}

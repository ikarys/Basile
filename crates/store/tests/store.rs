use basile_domain::investigation::{CaseStatus, LeadStatus, Origin, Stance, Strength};
use basile_domain::run::RunStatus;
use basile_domain::tools::{Layer, Switches, ToolCategory};
use basile_domain::{Access, Membership, TeamRole};
use basile_store::{
    PgPool, audit, cases, connect, jobs, local_accounts, map, sessions, settings, teams,
    tool_policy, users,
};
use rango::prelude::*;
use serde_json::json;
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

async fn pool() -> PgPool {
    let url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must point to a migrated database (just test)");
    connect(&url).await.unwrap()
}

#[tokio::test]
async fn upsert_on_login_is_idempotent() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let subject = format!("user-{}", Uuid::new_v4());

    let first = users::upsert_on_login(&mut conn, &subject, Some("a@example.com"), "First")
        .await
        .unwrap();
    let second = users::upsert_on_login(&mut conn, &subject, Some("b@example.com"), "Second")
        .await
        .unwrap();

    assert_eq!(first.id.0, second.id.0);
    assert_eq!(second.name.0, "Second");
    assert_eq!(
        second.email.as_ref().map(|e| e.0.as_str()),
        Some("b@example.com")
    );
}

#[tokio::test]
async fn login_keeps_locale() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let subject = format!("user-{}", Uuid::new_v4());

    let user = users::upsert_on_login(&mut conn, &subject, None, "Locale")
        .await
        .unwrap();
    users::set_locale(&mut conn, user.id.0, Some("fr"))
        .await
        .unwrap();
    let again = users::upsert_on_login(&mut conn, &subject, None, "Locale")
        .await
        .unwrap();

    assert_eq!(again.locale.map(|l| l.to_string()), Some("fr".to_string()));
}

#[tokio::test]
async fn session_lifecycle() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let subject = format!("user-{}", Uuid::new_v4());
    let user = users::upsert_on_login(&mut conn, &subject, None, "Name")
        .await
        .unwrap();

    let (token, session) = sessions::create(
        &mut conn,
        user.id.0,
        &Access::default(),
        Duration::minutes(60),
    )
    .await
    .unwrap();
    assert_ne!(token, &*session.token_hash);

    let found = sessions::find_valid(&mut conn, &token)
        .await
        .unwrap()
        .expect("session should be valid");
    assert_eq!(found.id.0, session.id.0);

    sessions::delete(&mut conn, &token).await.unwrap();
    assert!(
        sessions::find_valid(&mut conn, &token)
            .await
            .unwrap()
            .is_none()
    );

    let (expired_token, _) = sessions::create(
        &mut conn,
        user.id.0,
        &Access::default(),
        Duration::minutes(-1),
    )
    .await
    .unwrap();
    assert!(
        sessions::find_valid(&mut conn, &expired_token)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn audit_record_and_list() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let actor = format!("actor-{}", Uuid::new_v4());

    let event = audit::NewAuditEvent {
        actor: &actor,
        actor_name: "Test",
        action: audit::AuditAction::LlmTest,
        target: "target",
        outcome: audit::Outcome::Ok,
        details: json!({"k": "v"}),
    };
    let saved = audit::record(&mut conn, event).await.unwrap();

    let filter = audit::AuditFilter {
        actor: Some(actor.as_str()),
        action: None,
        before_id: None,
        limit: 10,
    };
    let rows = audit::list(&mut conn, &filter).await.unwrap();
    assert!(rows.iter().any(|r| r.id.0 == saved.id.0));
}

#[tokio::test]
async fn audit_append_only() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let actor = format!("actor-{}", Uuid::new_v4());

    let event = audit::NewAuditEvent {
        actor: &actor,
        actor_name: "Test",
        action: audit::AuditAction::LlmTest,
        target: "target",
        outcome: audit::Outcome::Ok,
        details: json!({}),
    };
    let saved = audit::record(&mut conn, event).await.unwrap();
    let id = saved.id.0.expect("audit id");

    let update_err = raw_execute(
        &mut *conn,
        "UPDATE audit_event SET actor = $1 WHERE id = $2",
        vec![SqlValue::Text("x".into()), SqlValue::BigInt(id)],
    )
    .await;
    assert!(update_err.unwrap_err().to_string().contains("append-only"));

    let delete_err = raw_execute(
        &mut *conn,
        "DELETE FROM audit_event WHERE id = $1",
        vec![SqlValue::BigInt(id)],
    )
    .await;
    assert!(delete_err.unwrap_err().to_string().contains("append-only"));

    let truncate_err = raw_execute(&mut *conn, "TRUNCATE audit_event", vec![]).await;
    assert!(
        truncate_err
            .unwrap_err()
            .to_string()
            .contains("append-only")
    );
}

#[tokio::test]
async fn audit_rollback() {
    let pool = pool().await;
    let actor = format!("actor-{}", Uuid::new_v4());

    let mut tx = pool.begin().await.unwrap();
    let event = audit::NewAuditEvent {
        actor: &actor,
        actor_name: "Test",
        action: audit::AuditAction::LlmTest,
        target: "target",
        outcome: audit::Outcome::Ok,
        details: json!({}),
    };
    audit::record(&mut tx, event).await.unwrap();
    tx.rollback().await.unwrap();

    let mut conn = pool.acquire().await.unwrap();
    let filter = audit::AuditFilter {
        actor: Some(actor.as_str()),
        action: None,
        before_id: None,
        limit: 10,
    };
    let rows = audit::list(&mut conn, &filter).await.unwrap();
    assert!(rows.is_empty());
}

// The job queue is shared, so job scenarios run sequentially in one test.
#[tokio::test]
async fn jobs() {
    jobs_lifecycle().await;
    claim_skips_locked_jobs().await;
    queue_depth_counts_runnable_jobs().await;
}

async fn queue_depth_counts_runnable_jobs() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (before, _) = jobs::queue_depth(&mut conn).await.unwrap();
    jobs::enqueue(
        &mut conn,
        &format!("kind-{}", Uuid::new_v4()),
        json!({}),
        "creator",
    )
    .await
    .unwrap();
    let (after, oldest) = jobs::queue_depth(&mut conn).await.unwrap();
    assert!(after > before);
    assert!(oldest >= 0.0);
}

async fn jobs_lifecycle() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let kind = format!("kind-{}", Uuid::new_v4());

    let job = jobs::enqueue(&mut conn, &kind, json!({}), "creator")
        .await
        .unwrap();
    let our_id = job.id.0;

    let mut claimed = None;
    loop {
        match jobs::claim(&mut conn, "worker", &kind).await.unwrap() {
            Some(j) if j.id.0 == our_id => {
                claimed = Some(j);
                break;
            }
            Some(_) => {}
            None => break,
        }
    }
    let claimed = claimed.expect("our job should be claimed");

    jobs::complete(&mut conn, claimed.id.0, "worker", json!({}))
        .await
        .unwrap();
    let done = jobs::get(&mut conn, claimed.id.0).await.unwrap().unwrap();
    assert_eq!(&*done.status, jobs::DONE);

    let kind = format!("kind-{}", Uuid::new_v4());
    let second = jobs::enqueue(&mut conn, &kind, json!({}), "creator")
        .await
        .unwrap();
    let second_id = second.id.0;

    let mut claimed_second = None;
    loop {
        match jobs::claim(&mut conn, "worker", &kind).await.unwrap() {
            Some(j) if j.id.0 == second_id => {
                claimed_second = Some(j);
                break;
            }
            Some(_) => {}
            None => break,
        }
    }
    let second = claimed_second.expect("second job should be claimed");

    jobs::fail(
        &mut conn,
        second.id.0,
        "worker",
        "retryable",
        Some(Duration::minutes(1)),
    )
    .await
    .unwrap();
    let retried = jobs::get(&mut conn, second.id.0).await.unwrap().unwrap();
    assert_eq!(&*retried.status, jobs::QUEUED);
    assert_eq!(retried.attempts.0, 1);

    sqlx::query("UPDATE job SET run_after = now() WHERE id = $1")
        .bind(second.id.0)
        .execute(&pool)
        .await
        .unwrap();
    jobs::claim(&mut conn, "worker", &kind)
        .await
        .unwrap()
        .unwrap();

    jobs::fail(&mut conn, second.id.0, "worker", "fatal", None)
        .await
        .unwrap();
    let failed = jobs::get(&mut conn, second.id.0).await.unwrap().unwrap();
    assert_eq!(&*failed.status, jobs::FAILED);
}

async fn claim_skips_locked_jobs() {
    let pool = pool().await;
    let kind = format!("kind-{}", Uuid::new_v4());
    let mut conn = pool.acquire().await.unwrap();
    jobs::enqueue(&mut conn, &kind, json!({}), "test")
        .await
        .unwrap();
    jobs::enqueue(&mut conn, &kind, json!({}), "test")
        .await
        .unwrap();

    // Two workers claim inside open transactions: they must never get the same job.
    let mut tx1 = pool.begin().await.unwrap();
    let mut tx2 = pool.begin().await.unwrap();
    let a = jobs::claim(&mut tx1, "w1", &kind)
        .await
        .unwrap()
        .expect("w1 claims a job");
    let b = jobs::claim(&mut tx2, "w2", &kind)
        .await
        .unwrap()
        .expect("w2 claims a job");
    assert_ne!(a.id.0, b.id.0);
    tx1.rollback().await.unwrap();
    tx2.rollback().await.unwrap();
}

#[tokio::test]
async fn ping_succeeds_on_live_pool() {
    let pool = pool().await;
    assert!(basile_store::ping(&pool).await.is_ok());
}

#[tokio::test]
async fn audit_round_trips_cjk() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let actor = format!("actor-{}", Uuid::new_v4());

    audit::record(
        &mut conn,
        audit::NewAuditEvent {
            actor: &actor,
            actor_name: "山田太郎",
            action: audit::AuditAction::LlmTest,
            target: "llm",
            outcome: audit::Outcome::Ok,
            details: json!({"note": "監視 🔥"}),
        },
    )
    .await
    .unwrap();

    let filter = audit::AuditFilter {
        actor: Some(actor.as_str()),
        action: None,
        before_id: None,
        limit: 10,
    };
    let rows = audit::list(&mut conn, &filter).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].actor_name.0, "山田太郎");
    assert_eq!(rows[0].details.0, json!({"note": "監視 🔥"}));
}

#[tokio::test]
async fn purge_expired_removes_only_expired() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let subject = format!("purge-{}", Uuid::new_v4());
    let user = users::upsert_on_login(&mut conn, &subject, None, "Purge")
        .await
        .unwrap();

    let (_, expired) = sessions::create(
        &mut conn,
        user.id.0,
        &Access::default(),
        Duration::minutes(-1),
    )
    .await
    .unwrap();
    let (valid_token, _) = sessions::create(
        &mut conn,
        user.id.0,
        &Access::default(),
        Duration::minutes(60),
    )
    .await
    .unwrap();

    // Other tests share the database, so their expired sessions may be purged too.
    let purged = sessions::purge_expired(&mut conn).await.unwrap();
    assert!(purged >= 1);

    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM session WHERE id = $1")
        .bind(expired.id.0)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert_eq!(remaining, 0);
    assert!(
        sessions::find_valid(&mut conn, &valid_token)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn access_for_unions_groups_and_members() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let tag = Uuid::new_v4();
    let a = teams::create(&mut conn, &format!("a-{tag}")).await.unwrap();
    let b = teams::create(&mut conn, &format!("b-{tag}")).await.unwrap();
    let group = format!("g-{tag}");
    teams::set_groups(&mut conn, a.id.0, &[(group.clone(), TeamRole::Viewer)])
        .await
        .unwrap();
    teams::set_groups(&mut conn, b.id.0, &[(group.clone(), TeamRole::Viewer)])
        .await
        .unwrap();
    let user = users::upsert_on_login(&mut conn, &format!("u-{tag}"), None, "U")
        .await
        .unwrap();
    teams::set_members(&mut conn, a.id.0, &[(user.id.0, TeamRole::Operator)])
        .await
        .unwrap();

    let access = teams::access_for(&mut conn, user.id.0, &[group], false)
        .await
        .unwrap();

    let mut want = vec![
        Membership {
            team_id: a.id.0,
            role: TeamRole::Operator,
        },
        Membership {
            team_id: b.id.0,
            role: TeamRole::Viewer,
        },
    ];
    want.sort_by_key(|m| m.team_id);
    assert_eq!(
        access,
        Access {
            platform_admin: false,
            memberships: want
        }
    );

    teams::set_groups(&mut conn, a.id.0, &[]).await.unwrap();
    assert!(teams::groups(&mut conn, a.id.0).await.unwrap().is_empty());
    teams::delete(&mut conn, a.id.0).await.unwrap();
    teams::delete(&mut conn, b.id.0).await.unwrap();
}

#[tokio::test]
async fn set_token_is_single_use_and_expires() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let name = format!("local-{}", Uuid::new_v4());
    let (user, token) = local_accounts::create(&mut conn, &name, "Local", None, true)
        .await
        .unwrap();
    assert_eq!(&*user.subject, format!("local:{name}"));

    let id = local_accounts::consume_set_token(&mut conn, &token, "hash1")
        .await
        .unwrap();
    assert_eq!(id, Some(user.id.0));
    assert!(
        local_accounts::consume_set_token(&mut conn, &token, "hash2")
            .await
            .unwrap()
            .is_none()
    );
    let (uid, hash, admin) = local_accounts::credential(&mut conn, &name)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (uid, hash.as_deref(), admin),
        (user.id.0, Some("hash1"), true)
    );

    let fresh = local_accounts::reset_link(&mut conn, user.id.0)
        .await
        .unwrap();
    sqlx::query("UPDATE local_credential SET set_token_expires_at = now() - interval '1 minute' WHERE user_id = $1")
        .bind(user.id.0)
        .execute(&mut *conn)
        .await
        .unwrap();
    assert!(
        local_accounts::consume_set_token(&mut conn, &fresh, "hash3")
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn set_token_stored_hashed() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let name = format!("local-{}", Uuid::new_v4());
    let (user, token) = local_accounts::create(&mut conn, &name, "Local", None, false)
        .await
        .unwrap();
    let stored: String =
        sqlx::query_scalar("SELECT set_token_hash FROM local_credential WHERE user_id = $1")
            .bind(user.id.0)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    assert_ne!(stored, token);
    assert_eq!(stored, sessions::hash_token(&token));
}

#[tokio::test]
async fn recent_failures_counts_window() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let key = format!("k-{}", Uuid::new_v4());
    local_accounts::record_failure(&mut conn, &key)
        .await
        .unwrap();
    local_accounts::record_failure(&mut conn, &key)
        .await
        .unwrap();
    sqlx::query("UPDATE login_failure SET failed_at = now() - interval '2 hours' WHERE ctid = (SELECT ctid FROM login_failure WHERE key = $1 LIMIT 1)")
        .bind(&key)
        .execute(&mut *conn)
        .await
        .unwrap();

    let since = OffsetDateTime::now_utc() - Duration::hours(1);
    assert_eq!(
        local_accounts::recent_failures(&mut conn, &key, since)
            .await
            .unwrap(),
        1
    );
    local_accounts::clear_failures(&mut conn, &key)
        .await
        .unwrap();
    assert_eq!(
        local_accounts::recent_failures(&mut conn, &key, since)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn relisted_tool_keeps_review() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let source = format!("src-{}", Uuid::new_v4().simple());
    let x = ("x".to_string(), ToolCategory::Write);

    let rows = tool_policy::sync_catalog(&mut conn, &source, std::slice::from_ref(&x))
        .await
        .unwrap();
    assert!(!rows[0].reviewed && rows[0].listed);
    tool_policy::set_tool(&mut conn, &source, "x", Some(ToolCategory::Read), true)
        .await
        .unwrap();
    let rows = tool_policy::sync_catalog(&mut conn, &source, &[])
        .await
        .unwrap();
    assert!(!rows[0].listed);
    let rows = tool_policy::sync_catalog(&mut conn, &source, std::slice::from_ref(&x))
        .await
        .unwrap();

    assert!(rows[0].reviewed && rows[0].listed);
    assert_eq!(rows[0].category_override, Some(ToolCategory::Read));
    assert_eq!(rows[0].hint_category, ToolCategory::Write);
}

#[tokio::test]
async fn reclassified_tool_loses_its_review() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let source = format!("src-{}", Uuid::new_v4().simple());
    let read = ("x".to_string(), ToolCategory::Read);
    tool_policy::sync_catalog(&mut conn, &source, std::slice::from_ref(&read))
        .await
        .unwrap();
    tool_policy::set_tool(&mut conn, &source, "x", None, true)
        .await
        .unwrap();

    let write = ("x".to_string(), ToolCategory::Write);
    let rows = tool_policy::sync_catalog(&mut conn, &source, std::slice::from_ref(&write))
        .await
        .unwrap();

    assert!(!rows[0].reviewed);
    assert_eq!(rows[0].hint_category, ToolCategory::Write);
}

#[tokio::test]
async fn ceiling_and_team_layers_are_distinct() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let source = format!("src-{}", Uuid::new_v4().simple());
    let team = teams::create(&mut conn, &format!("t-{}", Uuid::new_v4()))
        .await
        .unwrap();
    let ceiling = Layer {
        switches: Switches {
            read: true,
            write: true,
            destructive: false,
        },
        overrides: Default::default(),
    };
    let narrow = Layer {
        switches: Switches {
            read: true,
            write: false,
            destructive: false,
        },
        overrides: [("x".to_string(), true)].into(),
    };

    tool_policy::set_layer(&mut conn, None, &source, &ceiling)
        .await
        .unwrap();
    tool_policy::set_layer(&mut conn, Some(team.id.0), &source, &narrow)
        .await
        .unwrap();
    tool_policy::set_layer(&mut conn, None, &source, &ceiling)
        .await
        .unwrap();

    assert_eq!(
        tool_policy::layer(&mut conn, None, &source).await.unwrap(),
        Some(ceiling)
    );
    assert_eq!(
        tool_policy::layer(&mut conn, Some(team.id.0), &source)
            .await
            .unwrap(),
        Some(narrow)
    );
    assert_eq!(
        tool_policy::teams_for_source(&mut conn, &source)
            .await
            .unwrap(),
        vec![team.id.0]
    );
    tool_policy::delete_layer(&mut conn, team.id.0, &source)
        .await
        .unwrap();
    assert!(
        tool_policy::layer(&mut conn, Some(team.id.0), &source)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        tool_policy::layer(&mut conn, None, &source)
            .await
            .unwrap()
            .is_some()
    );
    teams::delete(&mut conn, team.id.0).await.unwrap();
}

#[tokio::test]
async fn duplicate_username_is_a_typed_unique_violation() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let username = format!("dup-{}", Uuid::new_v4().simple());
    local_accounts::create(&mut conn, &username, "First", None, false)
        .await
        .unwrap();
    let error = local_accounts::create(&mut conn, &username, "Second", None, false)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::UniqueViolation { .. }), "{error:?}");
}

#[tokio::test]
async fn purge_failures_drops_only_rows_before_the_cutoff() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let key = format!("user:purge-{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO login_failure (key, failed_at) VALUES ($1, now() - interval '1 hour')",
    )
    .bind(&key)
    .execute(&mut *conn)
    .await
    .unwrap();
    local_accounts::record_failure(&mut conn, &key)
        .await
        .unwrap();

    let purged = local_accounts::purge_failures(
        &mut conn,
        OffsetDateTime::now_utc() - Duration::minutes(15),
    )
    .await
    .unwrap();

    assert!(purged >= 1);
    let since = OffsetDateTime::now_utc() - Duration::hours(2);
    assert_eq!(
        local_accounts::recent_failures(&mut conn, &key, since)
            .await
            .unwrap(),
        1
    );
}

async fn fresh_case(
    conn: &mut basile_store::PgConnection,
) -> (Uuid, Uuid, cases::Case, cases::Run) {
    let team = teams::create(conn, &format!("team-{}", Uuid::new_v4()))
        .await
        .unwrap();
    let user = users::upsert_on_login(conn, &format!("user-{}", Uuid::new_v4()), None, "Asker")
        .await
        .unwrap();
    let (case, run) = cases::create(
        conn,
        team.id.0,
        "why is checkout slow?",
        &[],
        None,
        user.id.0,
        json!([]),
        json!({"max_steps": 30}),
        "",
        false,
    )
    .await
    .unwrap();
    (team.id.0, user.id.0, case, run)
}

fn new_evidence(case_id: Uuid, run_id: Uuid, admission: &str) -> cases::NewEvidence {
    cases::NewEvidence {
        case_id,
        run_id,
        source: "logs".into(),
        tool: "query".into(),
        arguments: json!({"q": "error"}),
        raw: "raw".into(),
        raw_sha256: "0".repeat(64),
        raw_chars: 3,
        truncated: false,
        compact: "raw".into(),
        admission: admission.into(),
        via_unverified: false,
    }
}

#[tokio::test]
async fn case_create_writes_question_step() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (team, _, case, run) = fresh_case(&mut conn).await;

    assert_eq!(case.team_id.unwrap().0, team);
    assert_eq!(&*run.status, "queued");
    let steps = cases::steps_after(&mut conn, run.id.0, -1).await.unwrap();
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].seq.0, 0);
    assert_eq!(&*steps[0].kind, "question");
    assert_eq!(steps[0].payload.0["text"], "why is checkout slow?");
    assert!(steps[0].payload.0.get("map_empty").is_none());
    assert_eq!(
        cases::run_for_case(&mut conn, case.id.0)
            .await
            .unwrap()
            .unwrap()
            .id
            .0,
        run.id.0
    );
    let listed = cases::list_for_teams(&mut conn, &[team], 10).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].run_status.as_deref(), Some("queued"));
}

#[tokio::test]
async fn append_step_numbers_sequentially() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_, _, _, run) = fresh_case(&mut conn).await;

    let a = cases::append_step(&mut conn, run.id.0, "assistant", json!({}))
        .await
        .unwrap();
    let b = cases::append_step(&mut conn, run.id.0, "tool_result", json!({}))
        .await
        .unwrap();
    assert_eq!((a, b), (1, 2));
}

#[tokio::test]
async fn steps_after_resumes_from_seq() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_, _, _, run) = fresh_case(&mut conn).await;
    for _ in 0..3 {
        cases::append_step(&mut conn, run.id.0, "assistant", json!({}))
            .await
            .unwrap();
    }

    let steps = cases::steps_after(&mut conn, run.id.0, 1).await.unwrap();
    let seqs: Vec<i32> = steps.iter().map(|s| s.seq.0).collect();
    assert_eq!(seqs, vec![2, 3]);
}

#[tokio::test]
async fn admitted_ids_are_per_case() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_, _, case_a, run_a) = fresh_case(&mut conn).await;
    let (_, _, case_b, run_b) = fresh_case(&mut conn).await;

    let a = cases::add_evidence(&mut conn, new_evidence(case_a.id.0, run_a.id.0, "admitted"))
        .await
        .unwrap();
    let held = cases::add_evidence(&mut conn, new_evidence(case_a.id.0, run_a.id.0, "held"))
        .await
        .unwrap();
    let b = cases::add_evidence(&mut conn, new_evidence(case_b.id.0, run_b.id.0, "admitted"))
        .await
        .unwrap();

    assert_eq!(
        cases::admitted_ids(&mut conn, case_a.id.0).await.unwrap(),
        vec![a]
    );
    assert_eq!(
        cases::admitted_ids(&mut conn, case_b.id.0).await.unwrap(),
        vec![b]
    );
    assert_eq!(
        cases::evidence_for_case(&mut conn, case_a.id.0)
            .await
            .unwrap()
            .len(),
        2
    );
    let fetched = cases::get_evidence(&mut conn, held).await.unwrap().unwrap();
    assert_eq!(&*fetched.admission, "held");
    assert_eq!(fetched.raw_chars.0, 3);
}

#[tokio::test]
async fn repeated_call_matches_only_same_run_and_arguments() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_, _, case_a, run_a) = fresh_case(&mut conn).await;
    let mut e = new_evidence(case_a.id.0, run_a.id.0, "admitted");
    e.arguments = json!({"q": "x"});
    let id = cases::add_evidence(&mut conn, e).await.unwrap();
    assert_eq!(
        cases::repeated_call(
            &mut conn,
            case_a.id.0,
            run_a.id.0,
            "logs",
            "query",
            &json!({"q": "x"}),
        )
        .await
        .unwrap(),
        Some(id)
    );
    assert_eq!(
        cases::repeated_call(
            &mut conn,
            case_a.id.0,
            run_a.id.0,
            "logs",
            "query",
            &json!({"q": "y"}),
        )
        .await
        .unwrap(),
        None
    );
    assert_eq!(
        cases::repeated_call(
            &mut conn,
            case_a.id.0,
            Uuid::new_v4(),
            "logs",
            "query",
            &json!({"q": "x"}),
        )
        .await
        .unwrap(),
        None
    );
    let summaries = cases::evidence_summaries_for_case(&mut conn, case_a.id.0)
        .await
        .unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].id, id);
    assert!(!summaries[0].compact.is_empty());
}

#[tokio::test]
async fn claim_filters_by_kind() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let kind = format!("kind-{}", Uuid::new_v4());
    let other = format!("kind-{}", Uuid::new_v4());
    jobs::enqueue(&mut conn, &kind, json!({}), "test")
        .await
        .unwrap();

    assert!(jobs::claim(&mut conn, "w", &other).await.unwrap().is_none());
    assert!(jobs::claim(&mut conn, "w", &kind).await.unwrap().is_some());
}

#[tokio::test]
async fn heartbeat_fails_after_lease_lost() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let kind = format!("kind-{}", Uuid::new_v4());
    jobs::enqueue(&mut conn, &kind, json!({}), "test")
        .await
        .unwrap();

    let job = jobs::claim(&mut conn, "w1", &kind).await.unwrap().unwrap();
    assert!(jobs::heartbeat(&mut conn, job.id.0, "w1").await.unwrap());

    // Aged only this job: a global zero-age requeue steals the running jobs of parallel tests.
    sqlx::query("UPDATE job SET locked_at = now() - interval '1 hour' WHERE id = $1")
        .bind(job.id.0)
        .execute(&pool)
        .await
        .unwrap();
    jobs::requeue_stale(&mut conn, Duration::minutes(30))
        .await
        .unwrap();
    assert!(!jobs::heartbeat(&mut conn, job.id.0, "w1").await.unwrap());
    let again = jobs::claim(&mut conn, "w2", &kind).await.unwrap().unwrap();
    assert_eq!(again.id.0, job.id.0);
    assert!(!jobs::heartbeat(&mut conn, job.id.0, "w1").await.unwrap());
    assert!(jobs::heartbeat(&mut conn, job.id.0, "w2").await.unwrap());
}

#[tokio::test]
async fn stale_owner_cannot_complete_or_fail_a_job_it_lost() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let kind = format!("kind-{}", Uuid::new_v4());
    jobs::enqueue(&mut conn, &kind, json!({}), "test")
        .await
        .unwrap();
    let job = jobs::claim(&mut conn, "w1", &kind).await.unwrap().unwrap();
    // Aged only this job: a global zero-age requeue would race with the other tests.
    sqlx::query("UPDATE job SET locked_at = now() - interval '1 hour' WHERE id = $1")
        .bind(job.id.0)
        .execute(&pool)
        .await
        .unwrap();
    jobs::requeue_stale(&mut conn, Duration::minutes(30))
        .await
        .unwrap();
    jobs::claim(&mut conn, "w2", &kind).await.unwrap().unwrap();

    jobs::complete(&mut conn, job.id.0, "w1", json!({}))
        .await
        .unwrap();
    jobs::fail(&mut conn, job.id.0, "w1", "late", None)
        .await
        .unwrap();
    let held = jobs::get(&mut conn, job.id.0).await.unwrap().unwrap();
    assert_eq!(&*held.status, jobs::RUNNING);
    assert_eq!(held.locked_by.as_ref().map(|w| w.0.as_str()), Some("w2"));

    jobs::complete(&mut conn, job.id.0, "w2", json!({}))
        .await
        .unwrap();
    let done = jobs::get(&mut conn, job.id.0).await.unwrap().unwrap();
    assert_eq!(&*done.status, jobs::DONE);
}

#[tokio::test]
async fn request_cancel_is_false_on_terminal_run() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_, _, _, live) = fresh_case(&mut conn).await;
    let (_, _, _, done) = fresh_case(&mut conn).await;

    assert!(cases::request_cancel(&mut conn, live.id.0).await.unwrap());
    assert!(
        cases::get_run(&mut conn, live.id.0)
            .await
            .unwrap()
            .unwrap()
            .cancel_requested
            .0
    );

    assert!(
        cases::set_run_state(
            &mut conn,
            done.id.0,
            RunStatus::Succeeded,
            json!({}),
            Some("done [E-1]"),
            Some(&[7]),
            None,
        )
        .await
        .unwrap()
    );
    assert!(
        !cases::set_run_state(
            &mut conn,
            done.id.0,
            RunStatus::Failed,
            json!({}),
            None,
            None,
            Some("late"),
        )
        .await
        .unwrap()
    );
    assert!(!cases::request_cancel(&mut conn, done.id.0).await.unwrap());
    let run = cases::get_run(&mut conn, done.id.0).await.unwrap().unwrap();
    assert_eq!(&*run.status, "succeeded");
    assert_eq!(
        run.conclusion.as_ref().map(|c| c.0.as_str()),
        Some("done [E-1]")
    );
    assert_eq!(run.unsupported_citations.unwrap().0, json!([7]));
    assert!(!run.cancel_requested.0);
}

#[tokio::test]
async fn deleting_team_cascades_cases() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (team, _, case, run) = fresh_case(&mut conn).await;
    let ev = cases::add_evidence(&mut conn, new_evidence(case.id.0, run.id.0, "admitted"))
        .await
        .unwrap();

    teams::delete(&mut conn, team).await.unwrap();

    assert!(cases::get(&mut conn, case.id.0).await.unwrap().is_none());
    assert!(cases::get_run(&mut conn, run.id.0).await.unwrap().is_none());
    assert!(cases::get_evidence(&mut conn, ev).await.unwrap().is_none());
    assert!(
        cases::steps_after(&mut conn, run.id.0, -1)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn deleting_user_with_cases_is_refused() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_, user, case, _) = fresh_case(&mut conn).await;

    let res = sqlx::query("DELETE FROM app_user WHERE id = $1")
        .bind(user)
        .execute(&mut *conn)
        .await;
    assert!(res.is_err());
    assert!(cases::get(&mut conn, case.id.0).await.unwrap().is_some());
}

#[tokio::test]
async fn local_account_delete_cascades_and_keeps_case_authors() {
    use local_accounts::DeleteOutcome;
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let suffix = Uuid::new_v4().simple();

    let (plain, _) = local_accounts::create(&mut conn, &format!("del-{suffix}"), "A", None, false)
        .await
        .unwrap();
    assert_eq!(
        local_accounts::delete(&mut conn, plain.id.0).await.unwrap(),
        DeleteOutcome::Deleted
    );
    assert!(
        local_accounts::username(&mut conn, plain.id.0)
            .await
            .unwrap()
            .is_none()
    );

    let sso = users::upsert_on_login(&mut conn, &format!("sso-{suffix}"), None, "Sso")
        .await
        .unwrap();
    assert_eq!(
        local_accounts::delete(&mut conn, sso.id.0).await.unwrap(),
        DeleteOutcome::NotFound
    );

    let (author, _) =
        local_accounts::create(&mut conn, &format!("auth-{suffix}"), "B", None, false)
            .await
            .unwrap();
    let team = teams::create(&mut conn, &format!("team-{suffix}"))
        .await
        .unwrap();
    cases::create(
        &mut conn,
        team.id.0,
        "q",
        &[],
        None,
        author.id.0,
        json!([]),
        json!({}),
        "",
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        local_accounts::delete(&mut conn, author.id.0)
            .await
            .unwrap(),
        DeleteOutcome::HasCases
    );
    assert!(
        local_accounts::username(&mut conn, author.id.0)
            .await
            .unwrap()
            .is_some()
    );
}

async fn add_run_in_tx(
    pool: &PgPool,
    case_id: Uuid,
    question: &str,
    connectors: &[String],
) -> cases::AddRun {
    let mut tx = basile_store::begin(pool).await.unwrap();
    let out = cases::add_run(
        &mut tx,
        case_id,
        question,
        connectors,
        None,
        json!([]),
        json!({}),
        "",
        "",
        false,
        None,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    out
}

async fn conclude(conn: &mut basile_store::PgConnection, run_id: Uuid) {
    cases::set_run_state(
        conn,
        run_id,
        RunStatus::Succeeded,
        json!({}),
        Some("done"),
        None,
        None,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn follow_up_run_is_refused_while_the_latest_run_is_active() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_, _, case, run) = fresh_case(&mut conn).await;
    let grafana = ["grafana".to_string()];

    assert!(matches!(
        add_run_in_tx(&pool, case.id.0, "and now?", &grafana).await,
        cases::AddRun::Busy
    ));
    conclude(&mut conn, run.id.0).await;
    let cases::AddRun::Added(second) = add_run_in_tx(&pool, case.id.0, "and now?", &grafana).await
    else {
        panic!("expected Added");
    };

    let runs = cases::runs_for_case(&mut conn, case.id.0).await.unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].id.0, run.id.0);
    assert_eq!(runs[1].id.0, second.id.0);
    let steps = cases::steps_after(&mut conn, second.id.0, -1)
        .await
        .unwrap();
    let mut payload = steps[0].payload.0.clone();
    let asked_at = payload["asked_at"].take();
    assert!(
        asked_at
            .as_str()
            .is_some_and(|at| OffsetDateTime::parse(at, &Rfc3339).is_ok())
    );
    assert_eq!(
        payload,
        json!({"text": "and now?", "connectors": ["grafana"], "asked_at": null, "map_empty": true})
    );
}

#[tokio::test]
async fn concurrent_follow_ups_add_one_run() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_, _, case, run) = fresh_case(&mut conn).await;
    conclude(&mut conn, run.id.0).await;

    let (a, b) = tokio::join!(
        add_run_in_tx(&pool, case.id.0, "one", &[]),
        add_run_in_tx(&pool, case.id.0, "two", &[])
    );
    let added = [a, b]
        .iter()
        .filter(|o| matches!(o, cases::AddRun::Added(_)))
        .count();
    assert_eq!(added, 1);
}

#[tokio::test]
async fn cancelling_a_queued_run_ends_it_and_frees_the_case() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_, _, case, run) = fresh_case(&mut conn).await;

    assert!(cases::request_cancel(&mut conn, run.id.0).await.unwrap());
    let ended = cases::get_run(&mut conn, run.id.0).await.unwrap().unwrap();
    assert_eq!(&*ended.status, "cancelled");
    assert!(
        !cases::set_run_state(
            &mut conn,
            run.id.0,
            RunStatus::Running,
            json!({}),
            None,
            None,
            None,
        )
        .await
        .unwrap()
    );
    assert!(matches!(
        add_run_in_tx(&pool, case.id.0, "again", &[]).await,
        cases::AddRun::Added(_)
    ));
}

// The map tables are shared by every test, so each test works in its own random source.
fn fresh_source() -> String {
    format!("src-{}", Uuid::new_v4())
}

async fn alias(
    conn: &mut basile_store::PgConnection,
    entity: &str,
    source: &str,
    selector: &str,
    status: &str,
) -> i64 {
    map::store_alias(
        conn, entity, "service", source, selector, "learned", status, None,
    )
    .await
    .unwrap()
    .alias_id
}

fn selectors(found: &[map::Alias]) -> Vec<&str> {
    found.iter().map(|a| a.selector.as_str()).collect()
}

#[tokio::test]
async fn discovery_case_needs_no_team() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_, user, _, _) = fresh_case(&mut conn).await;

    let (case, run) =
        cases::create_discovery(&mut conn, "map it", &[], user, json!([]), json!({}), None)
            .await
            .unwrap();
    assert!(case.team_id.is_none());
    assert_eq!(&*case.kind, "discovery");
    assert_eq!(&*run.status, "queued");

    let raw_ask = sqlx::query(
        "INSERT INTO \"case\" (id, kind, question, created_by, created_at) \
         VALUES ($1, 'ask', 'q', $2, now())",
    )
    .bind(Uuid::new_v4())
    .bind(user)
    .execute(&mut *conn)
    .await;
    assert!(
        raw_ask.is_err(),
        "an ask case without a team must violate the CHECK"
    );
}

#[tokio::test]
async fn discovery_cases_stay_out_of_team_lists() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_, user, _, _) = fresh_case(&mut conn).await;
    let team_ids: Vec<Uuid> = teams::list(&mut conn)
        .await
        .unwrap()
        .iter()
        .map(|t| t.id.0)
        .collect();
    let (case, _) =
        cases::create_discovery(&mut conn, "map it", &[], user, json!([]), json!({}), None)
            .await
            .unwrap();

    let listed = cases::list_for_teams(&mut conn, &team_ids, 10_000)
        .await
        .unwrap();
    assert!(listed.iter().all(|c| c.id != case.id.0));
    let discoveries = cases::list_discoveries(&mut conn).await.unwrap();
    assert!(
        discoveries
            .iter()
            .any(|c| c.id == case.id.0 && c.team_id.is_none())
    );
}

#[tokio::test]
async fn step_zero_carries_the_frozen_map() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (team, user, _, _) = fresh_case(&mut conn).await;

    let (_, run) = cases::create(
        &mut conn,
        team,
        "q",
        &[],
        None,
        user,
        json!([]),
        json!({}),
        "MAP",
        false,
    )
    .await
    .unwrap();
    let steps = cases::steps_after(&mut conn, run.id.0, -1).await.unwrap();
    assert_eq!(steps[0].payload.0["map"], "MAP");
}

#[tokio::test]
async fn step_zero_has_no_map_key_when_empty() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_, _, _, run) = fresh_case(&mut conn).await;
    let steps = cases::steps_after(&mut conn, run.id.0, -1).await.unwrap();
    assert!(steps[0].payload.0.get("map").is_none());
}

#[tokio::test]
async fn rejected_alias_stays_rejected() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (src, name) = (fresh_source(), format!("e-{}", Uuid::new_v4()));
    let id = alias(&mut conn, &name, &src, "{app=\"x\"}", "proposed").await;
    assert!(map::set_status(&mut conn, id, "rejected").await.unwrap());

    let again = map::store_alias(
        &mut conn,
        &name,
        "service",
        &src,
        "{app=\"x\"}",
        "learned",
        "proposed",
        None,
    )
    .await
    .unwrap();
    assert!(!again.created);
    assert_eq!(again.alias_id, id);
    let all = map::list(&mut conn, Some(&src), None, None, None)
        .await
        .unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].status, "rejected");
}

#[tokio::test]
async fn storing_twice_is_one_row() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (src, name) = (fresh_source(), format!("e-{}", Uuid::new_v4()));
    let first = alias(&mut conn, &name, &src, "a", "proposed").await;
    let second = alias(&mut conn, &name, &src, "a", "proposed").await;
    assert_eq!(first, second);
    assert_eq!(
        map::list(&mut conn, Some(&src), None, None, None)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn usable_hides_rejected_evicted_and_other_sources() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (src, other) = (fresh_source(), fresh_source());
    let name = format!("e-{}", Uuid::new_v4());
    alias(&mut conn, &name, &src, "ok", "proposed").await;
    alias(&mut conn, &name, &src, "confirmed", "confirmed").await;
    let rejected = alias(&mut conn, &name, &src, "rejected", "proposed").await;
    map::set_status(&mut conn, rejected, "rejected")
        .await
        .unwrap();
    alias(&mut conn, &name, &src, "evicted", "proposed").await;
    for _ in 0..3 {
        map::record_use(&mut conn, &src, &json!({"q": "evicted"}), false)
            .await
            .unwrap();
    }
    alias(&mut conn, &name, &other, "elsewhere", "proposed").await;

    let found = map::usable(&mut conn, std::slice::from_ref(&src))
        .await
        .unwrap();
    assert_eq!(selectors(&found), ["confirmed", "ok"]);
}

#[tokio::test]
async fn record_use_counts_hits_and_misses() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (src, name) = (fresh_source(), format!("e-{}", Uuid::new_v4()));
    alias(&mut conn, &name, &src, "needle", "proposed").await;
    let sources = [src.clone()];
    let args = json!({"query": "rate(needle[5m])"});

    map::record_use(&mut conn, &src, &json!({"query": "unrelated"}), false)
        .await
        .unwrap();
    for _ in 0..2 {
        map::record_use(&mut conn, &src, &args, false)
            .await
            .unwrap();
    }
    let a = &map::usable(&mut conn, &sources).await.unwrap()[0];
    assert_eq!((a.hits, a.misses_in_a_row), (0, 2));
    assert!(a.last_used_at.is_some());

    map::record_use(&mut conn, &src, &args, true).await.unwrap();
    let a = &map::usable(&mut conn, &sources).await.unwrap()[0];
    assert_eq!((a.hits, a.misses_in_a_row), (1, 0));

    for _ in 0..3 {
        map::record_use(&mut conn, &src, &args, false)
            .await
            .unwrap();
    }
    assert!(map::usable(&mut conn, &sources).await.unwrap().is_empty());
}

#[tokio::test]
async fn search_escapes_like_wildcards() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let src = fresh_source();
    let sources = [src.clone()];
    for (i, sel) in ["a%b", "a_b", "a\\b", "axb", "checkout"].iter().enumerate() {
        alias(
            &mut conn,
            &format!("e{i}-{}", Uuid::new_v4().simple()),
            &src,
            sel,
            "proposed",
        )
        .await;
    }
    for (q, want) in [("%", "a%b"), ("_", "a_b"), ("\\", "a\\b")] {
        let (found, _) = map::search(&mut conn, &sources, q).await.unwrap();
        // entity names are "e<i>-<hex>": none contains %, _ or \
        assert_eq!(selectors(&found), [want], "query {q:?}");
    }
    let (found, _) = map::search(&mut conn, &sources, "CHECKOUT").await.unwrap();
    assert_eq!(selectors(&found), ["checkout"]);
}

#[tokio::test]
async fn search_finds_notes_and_caps_aliases() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let src = fresh_source();
    map::set_note(
        &mut conn,
        &src,
        "Retention is 7 days",
        "manual",
        "confirmed",
        None,
    )
    .await
    .unwrap();
    for i in 0..55 {
        alias(
            &mut conn,
            &format!("cap-{}-{i}", Uuid::new_v4().simple()),
            &src,
            "sel",
            "proposed",
        )
        .await;
    }
    let (found, notes) = map::search(&mut conn, std::slice::from_ref(&src), "retention")
        .await
        .unwrap();
    assert!(found.is_empty());
    assert_eq!(notes.len(), 1);
    let (found, _) = map::search(&mut conn, std::slice::from_ref(&src), "sel")
        .await
        .unwrap();
    assert_eq!(found.len(), 50);
}

#[tokio::test]
async fn forget_rejects_proposed_and_misses_confirmed() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (src, other) = (fresh_source(), fresh_source());
    let name = format!("e-{}", Uuid::new_v4());
    let proposed = alias(&mut conn, &name, &src, "p", "proposed").await;
    let confirmed = alias(&mut conn, &name, &src, "c", "confirmed").await;
    let sources = [src.clone()];

    assert_eq!(
        map::forget(&mut conn, proposed, &[other]).await.unwrap(),
        map::Forgot::Unknown
    );
    assert_eq!(
        map::forget(&mut conn, proposed, &sources).await.unwrap(),
        map::Forgot::Rejected
    );
    assert_eq!(
        map::forget(&mut conn, proposed, &sources).await.unwrap(),
        map::Forgot::Unknown
    );
    assert_eq!(
        map::forget(&mut conn, confirmed, &sources).await.unwrap(),
        map::Forgot::Missed
    );
    let all = map::list(&mut conn, Some(&src), None, Some("confirmed"), None)
        .await
        .unwrap();
    assert_eq!(
        (all[0].status.as_str(), all[0].misses_in_a_row),
        ("confirmed", 1)
    );
}

#[tokio::test]
async fn correct_and_confirm_reset_misses() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (src, name) = (fresh_source(), format!("e-{}", Uuid::new_v4()));
    let a = alias(&mut conn, &name, &src, "old", "proposed").await;
    let b = alias(&mut conn, &name, &src, "other", "proposed").await;
    for _ in 0..3 {
        map::record_use(&mut conn, &src, &json!("old other"), false)
            .await
            .unwrap();
    }
    assert!(
        map::usable(&mut conn, std::slice::from_ref(&src))
            .await
            .unwrap()
            .is_empty()
    );

    assert!(map::set_status(&mut conn, b, "confirmed").await.unwrap());
    assert!(map::correct(&mut conn, a, "new").await.unwrap());
    let all = map::list(&mut conn, Some(&src), None, None, None)
        .await
        .unwrap();
    assert_eq!(all.len(), 2);
    for x in &all {
        assert_eq!((x.status.as_str(), x.misses_in_a_row), ("confirmed", 0));
    }
    let fixed = all.iter().find(|x| x.id == a).unwrap();
    assert_eq!(
        (fixed.selector.as_str(), fixed.origin.as_str()),
        ("new", "manual")
    );

    let clash = map::correct(&mut conn, a, "other").await.unwrap_err();
    assert!(matches!(clash, Error::UniqueViolation { .. }), "{clash:?}");
    assert!(!map::correct(&mut conn, i64::MAX, "x").await.unwrap());
}

#[tokio::test]
async fn propose_note_never_overwrites_a_human_decision() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (a, b) = (fresh_source(), fresh_source());
    map::propose_note(&mut conn, &a, "first").await.unwrap();
    map::propose_note(&mut conn, &a, "second").await.unwrap();
    map::set_note(&mut conn, &b, "human", "manual", "confirmed", None)
        .await
        .unwrap();
    map::propose_note(&mut conn, &b, "robot").await.unwrap();
    assert!(
        map::set_note_status(&mut conn, &b, "rejected")
            .await
            .unwrap()
    );
    map::propose_note(&mut conn, &b, "robot").await.unwrap();

    let notes = map::all_notes(&mut conn).await.unwrap();
    let get = |s: &str| notes.iter().find(|n| n.source == s).unwrap();
    assert_eq!(
        (get(&a).body.as_str(), get(&a).status.as_str()),
        ("second", "proposed")
    );
    assert_eq!(
        (get(&b).body.as_str(), get(&b).status.as_str()),
        ("human", "rejected")
    );
    assert!(map::notes(&mut conn, &[b]).await.unwrap().is_empty());
}

#[tokio::test]
async fn settings_set_get_reset() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let by = Uuid::new_v4();
    // Only this test writes `search_page_lines`.
    let key = "search_page_lines";
    assert_eq!(settings::reset(&mut conn, key).await.unwrap(), None);

    assert_eq!(settings::set(&mut conn, key, 50, by).await.unwrap(), None);
    assert_eq!(
        settings::set(&mut conn, key, 60, by).await.unwrap(),
        Some(50)
    );
    assert_eq!(
        settings::load(&mut conn).await.unwrap().search_page_lines,
        60
    );

    assert_eq!(settings::reset(&mut conn, key).await.unwrap(), Some(60));
    assert_eq!(
        settings::load(&mut conn).await.unwrap().search_page_lines,
        300
    );
}

#[tokio::test]
async fn concurrent_set_keeps_one_row() {
    let pool = pool().await;
    let (mut a, mut b) = (pool.acquire().await.unwrap(), pool.acquire().await.unwrap());
    let key = format!("test-{}", Uuid::new_v4());
    let (ra, rb) = tokio::join!(
        settings::set(&mut a, &key, 1, Uuid::new_v4()),
        settings::set(&mut b, &key, 2, Uuid::new_v4()),
    );
    ra.unwrap();
    rb.unwrap();
    let rows = settings::rows(&mut a).await.unwrap();
    assert_eq!(rows.iter().filter(|(k, _)| *k == key).count(), 1);
    settings::reset(&mut a, &key).await.unwrap();
}

async fn count(
    conn: &mut basile_store::PgConnection,
    sql: &str,
    id: impl for<'q> sqlx::Encode<'q, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send,
) -> i64 {
    sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql.to_string()))
        .bind(id)
        .fetch_one(&mut *conn)
        .await
        .unwrap()
}

#[tokio::test]
async fn leads_create_link_upsert() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_, user, case, run) = fresh_case(&mut conn).await;
    let ev = cases::add_evidence(&mut conn, new_evidence(case.id.0, run.id.0, "admitted"))
        .await
        .unwrap();
    let id = basile_store::leads::create(
        &mut conn,
        case.id.0,
        "bad deploy",
        Origin::Human,
        Some(user),
    )
    .await
    .unwrap();

    basile_store::leads::link(&mut conn, id, ev, Stance::For, Strength::Weak)
        .await
        .unwrap();
    basile_store::leads::link(&mut conn, id, ev, Stance::Against, Strength::Strong)
        .await
        .unwrap();

    let lead = basile_store::leads::get(&mut conn, id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (&*lead.title, &*lead.status, &*lead.origin),
        ("bad deploy", "open", "human")
    );
    assert_eq!(lead.created_by.unwrap().0, user);
    assert_eq!(
        basile_store::leads::for_case(&mut conn, case.id.0)
            .await
            .unwrap()
            .len(),
        1
    );
    let links = basile_store::leads::links_for_case(&mut conn, case.id.0)
        .await
        .unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(
        (&*links[0].stance, &*links[0].strength),
        ("against", "strong")
    );
}

#[tokio::test]
async fn lead_status_and_cascade() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_, _, case, run) = fresh_case(&mut conn).await;
    let keep = cases::add_evidence(&mut conn, new_evidence(case.id.0, run.id.0, "admitted"))
        .await
        .unwrap();
    let gone = cases::add_evidence(&mut conn, new_evidence(case.id.0, run.id.0, "admitted"))
        .await
        .unwrap();
    let id = basile_store::leads::create(&mut conn, case.id.0, "cache", Origin::Agent, None)
        .await
        .unwrap();
    basile_store::leads::link(&mut conn, id, keep, Stance::For, Strength::Moderate)
        .await
        .unwrap();
    basile_store::leads::link(&mut conn, id, gone, Stance::For, Strength::Moderate)
        .await
        .unwrap();

    basile_store::leads::set_status(&mut conn, id, LeadStatus::Dismissed, Some("noise"))
        .await
        .unwrap();
    let lead = basile_store::leads::get(&mut conn, id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (&*lead.status, lead.reason.as_deref()),
        ("dismissed", Some("noise"))
    );
    assert!(lead.updated_at.0 >= lead.created_at.0);

    sqlx::query("DELETE FROM evidence WHERE id = $1")
        .bind(gone)
        .execute(&mut *conn)
        .await
        .unwrap();
    assert_eq!(
        count(
            &mut conn,
            "SELECT count(*) FROM lead_link WHERE lead_id = $1",
            id
        )
        .await,
        1
    );
    sqlx::query("DELETE FROM \"case\" WHERE id = $1")
        .bind(case.id.0)
        .execute(&mut *conn)
        .await
        .unwrap();
    assert_eq!(
        count(&mut conn, "SELECT count(*) FROM lead WHERE id = $1", id).await,
        0
    );
    assert_eq!(
        count(
            &mut conn,
            "SELECT count(*) FROM lead_link WHERE lead_id = $1",
            id
        )
        .await,
        0
    );
}

#[tokio::test]
async fn admission_round_trip() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_, user, case, run) = fresh_case(&mut conn).await;
    let ev = cases::add_evidence(&mut conn, new_evidence(case.id.0, run.id.0, "admitted"))
        .await
        .unwrap();

    cases::set_admission(&mut conn, ev, false, Some("stale"), Some(user))
        .await
        .unwrap();
    assert!(
        !cases::admitted_ids(&mut conn, case.id.0)
            .await
            .unwrap()
            .contains(&ev)
    );
    let row = cases::get_evidence(&mut conn, ev).await.unwrap().unwrap();
    assert_eq!(&*row.admission, "rejected");
    assert_eq!(row.admission_reason.as_deref(), Some("stale"));
    assert_eq!(row.admission_by.unwrap().0, user);

    cases::set_admission(&mut conn, ev, true, None, None)
        .await
        .unwrap();
    assert!(
        cases::admitted_ids(&mut conn, case.id.0)
            .await
            .unwrap()
            .contains(&ev)
    );
    let row = cases::get_evidence(&mut conn, ev).await.unwrap().unwrap();
    assert!(row.admission_reason.is_none() && row.admission_by.is_none());
}

#[tokio::test]
async fn case_close_and_reopen() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_, user, case, _) = fresh_case(&mut conn).await;
    let lead = basile_store::leads::create(&mut conn, case.id.0, "disk", Origin::Agent, None)
        .await
        .unwrap();

    cases::set_status(
        &mut conn,
        case.id.0,
        CaseStatus::Solved,
        Some(lead),
        Some(user),
    )
    .await
    .unwrap();
    let c = cases::get(&mut conn, case.id.0).await.unwrap().unwrap();
    assert_eq!(&*c.status, "solved");
    assert_eq!(c.retained_lead_id.map(|v| v.0), Some(lead));
    assert_eq!(c.closed_by.unwrap().0, user);
    assert!(c.closed_at.is_some());

    cases::set_status(
        &mut conn,
        case.id.0,
        CaseStatus::Open,
        Some(lead),
        Some(user),
    )
    .await
    .unwrap();
    let c = cases::get(&mut conn, case.id.0).await.unwrap().unwrap();
    assert_eq!(&*c.status, "open");
    assert!(c.retained_lead_id.is_none() && c.closed_by.is_none() && c.closed_at.is_none());
}

#[tokio::test]
async fn add_run_on_closed_case() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_, _, case, run) = fresh_case(&mut conn).await;
    conclude(&mut conn, run.id.0).await;
    cases::set_status(&mut conn, case.id.0, CaseStatus::Cold, None, None)
        .await
        .unwrap();

    assert!(matches!(
        add_run_in_tx(&pool, case.id.0, "again", &[]).await,
        cases::AddRun::Closed
    ));
    assert_eq!(
        cases::runs_for_case(&mut conn, case.id.0)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn question_payload_carries_leads() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_, _, case, run) = fresh_case(&mut conn).await;
    conclude(&mut conn, run.id.0).await;
    let mut tx = basile_store::begin(&pool).await.unwrap();
    let out = cases::add_run(
        &mut tx,
        case.id.0,
        "next",
        &[],
        None,
        json!([]),
        json!({}),
        "MAP",
        "L-1 open",
        false,
        None,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let cases::AddRun::Added(second) = out else {
        panic!("expected Added")
    };

    let steps = cases::steps_after(&mut conn, second.id.0, -1)
        .await
        .unwrap();
    assert_eq!(steps[0].payload.0["leads"], "L-1 open");
    assert_eq!(steps[0].payload.0["map"], "MAP");
    let first = cases::steps_after(&mut conn, run.id.0, -1).await.unwrap();
    assert!(first[0].payload.0.get("leads").is_none());
}

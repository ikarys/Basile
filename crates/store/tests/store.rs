use alert_sleuth_store::{PgPool, audit, connect, jobs, sessions, users};
use chrono::Duration;
use rango::prelude::*;
use serde_json::json;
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
        &["admin".to_string()],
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

    let (expired_token, _) = sessions::create(&mut conn, user.id.0, &[], Duration::minutes(-1))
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
        match jobs::claim(&mut conn, "worker").await.unwrap() {
            Some(j) if j.id.0 == our_id => {
                claimed = Some(j);
                break;
            }
            Some(_) => {}
            None => break,
        }
    }
    let claimed = claimed.expect("our job should be claimed");

    jobs::complete(&mut conn, claimed.id.0, json!({}))
        .await
        .unwrap();
    let done = jobs::get(&mut conn, claimed.id.0).await.unwrap().unwrap();
    assert_eq!(&*done.status, jobs::DONE);

    let second = jobs::enqueue(
        &mut conn,
        &format!("kind-{}", Uuid::new_v4()),
        json!({}),
        "creator",
    )
    .await
    .unwrap();
    let second_id = second.id.0;

    let mut claimed_second = None;
    loop {
        match jobs::claim(&mut conn, "worker").await.unwrap() {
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
        "retryable",
        Some(Duration::minutes(1)),
    )
    .await
    .unwrap();
    let retried = jobs::get(&mut conn, second.id.0).await.unwrap().unwrap();
    assert_eq!(&*retried.status, jobs::QUEUED);
    assert_eq!(retried.attempts.0, 1);

    jobs::fail(&mut conn, second.id.0, "fatal", None)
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
    let a = jobs::claim(&mut tx1, "w1")
        .await
        .unwrap()
        .expect("w1 claims a job");
    let b = jobs::claim(&mut tx2, "w2")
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
    assert!(alert_sleuth_store::ping(&pool).await.is_ok());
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

    let (_, expired) = sessions::create(&mut conn, user.id.0, &[], Duration::minutes(-1))
        .await
        .unwrap();
    let (valid_token, _) = sessions::create(&mut conn, user.id.0, &[], Duration::minutes(60))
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

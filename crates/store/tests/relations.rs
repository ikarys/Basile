use basile_domain::memory::{EntityKind, RelationKind, Signal};
use basile_store::{PgConnection, PgPool, cases, connect, relations, teams, users};
use serde_json::json;
use uuid::Uuid;

async fn pool() -> PgPool {
    let url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must point to a migrated database (just test)");
    connect(&url).await.unwrap()
}

async fn fresh_case(conn: &mut PgConnection) -> (Uuid, Uuid, cases::Case, cases::Run) {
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
        user.id.0,
        json!([]),
        json!({"max_steps": 30}),
        "",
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

async fn evidence_id(conn: &mut PgConnection, case: &cases::Case, run: &cases::Run) -> i64 {
    cases::add_evidence(conn, new_evidence(case.id.0, run.id.0, "admitted"))
        .await
        .unwrap()
}

async fn find(conn: &mut PgConnection, id: i64) -> relations::Relation {
    relations::list(conn)
        .await
        .unwrap()
        .into_iter()
        .find(|relation| relation.id == id)
        .unwrap()
}

async fn record_relation(
    conn: &mut PgConnection,
    from: &str,
    to: &str,
    signal: Signal,
    evidence_id: Option<i64>,
    support: i64,
) -> relations::Recorded {
    relations::record(
        conn,
        relations::NewRelation {
            from: (from, EntityKind::Service),
            kind: RelationKind::RunsIn,
            to: (to, EntityKind::Database),
            signal,
            support,
            evidence_id,
            origin: "learned",
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn learned_relation_is_usable_at_once() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_team, _user, case, run) = fresh_case(&mut conn).await;
    let evidence = evidence_id(&mut conn, &case, &run).await;
    let from = format!("svc-{}", Uuid::new_v4());
    let to = format!("db-{}", Uuid::new_v4());

    let recorded = record_relation(&mut conn, &from, &to, Signal::Content, Some(evidence), 1).await;
    let id = match recorded {
        relations::Recorded::Created(id) => id,
        other => panic!("expected Created, got {other:?}"),
    };

    let relation = find(&mut conn, id).await;
    assert_eq!(relation.status, "proposed");

    let usable = relations::usable(&mut conn).await.unwrap();
    assert!(usable.iter().any(|relation| relation.id == id));
}

#[tokio::test]
async fn three_misses_take_it_out_of_use() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_team, _user, case, run) = fresh_case(&mut conn).await;
    let evidence = evidence_id(&mut conn, &case, &run).await;
    let from = format!("svc-{}", Uuid::new_v4());
    let to = format!("db-{}", Uuid::new_v4());

    let recorded = record_relation(&mut conn, &from, &to, Signal::Content, Some(evidence), 1).await;
    let id = match recorded {
        relations::Recorded::Created(id) => id,
        other => panic!("expected Created, got {other:?}"),
    };

    sqlx::query("UPDATE entity_relation SET misses_in_a_row = 3 WHERE id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await
        .unwrap();

    let usable = relations::usable(&mut conn).await.unwrap();
    assert!(!usable.iter().any(|relation| relation.id == id));

    let all = relations::list(&mut conn).await.unwrap();
    assert!(all.iter().any(|relation| relation.id == id));
}

#[tokio::test]
async fn rejected_fingerprint_is_not_relearned() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_team, _user, case, run) = fresh_case(&mut conn).await;
    let evidence = evidence_id(&mut conn, &case, &run).await;
    let from = format!("svc-{}", Uuid::new_v4());
    let to = format!("db-{}", Uuid::new_v4());

    let recorded = record_relation(&mut conn, &from, &to, Signal::Content, Some(evidence), 1).await;
    let id = match recorded {
        relations::Recorded::Created(id) => id,
        other => panic!("expected Created, got {other:?}"),
    };

    assert!(
        relations::set_status(&mut conn, id, "rejected")
            .await
            .unwrap()
    );

    let recorded = record_relation(&mut conn, &from, &to, Signal::Content, Some(evidence), 1).await;
    assert_eq!(recorded, relations::Recorded::Rejected);

    let relation = find(&mut conn, id).await;
    assert_eq!(relation.status, "rejected");
}

#[tokio::test]
async fn seen_again_grows_support_and_resets_misses() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_team, _user, case, run) = fresh_case(&mut conn).await;
    let evidence = evidence_id(&mut conn, &case, &run).await;
    let from = format!("svc-{}", Uuid::new_v4());
    let to = format!("db-{}", Uuid::new_v4());

    let recorded = record_relation(&mut conn, &from, &to, Signal::Content, Some(evidence), 2).await;
    let id = match recorded {
        relations::Recorded::Created(id) => id,
        other => panic!("expected Created, got {other:?}"),
    };

    sqlx::query("UPDATE entity_relation SET misses_in_a_row = 2 WHERE id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await
        .unwrap();

    let before = find(&mut conn, id).await.last_seen_at;
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;

    let recorded = record_relation(&mut conn, &from, &to, Signal::Content, Some(evidence), 3).await;
    assert_eq!(recorded, relations::Recorded::Seen(id));

    let relation = find(&mut conn, id).await;
    assert_eq!(relation.support, 5);
    assert_eq!(relation.misses_in_a_row, 0);
    assert!(relation.last_seen_at > before);
}

#[tokio::test]
async fn name_signal_is_never_auto_confirmed() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_team, _user, case, run) = fresh_case(&mut conn).await;
    let evidence = evidence_id(&mut conn, &case, &run).await;
    let from = format!("svc-{}", Uuid::new_v4());
    let to = format!("db-{}", Uuid::new_v4());

    let recorded = record_relation(&mut conn, &from, &to, Signal::Name, Some(evidence), 1).await;
    let id = match recorded {
        relations::Recorded::Created(id) => id,
        other => panic!("expected Created, got {other:?}"),
    };

    for _ in 0..4 {
        let recorded =
            record_relation(&mut conn, &from, &to, Signal::Name, Some(evidence), 1).await;
        assert_eq!(recorded, relations::Recorded::Seen(id));
    }

    let relation = find(&mut conn, id).await;
    assert_eq!(relation.status, "proposed");
    assert_eq!(relation.signal, "name");
}

#[tokio::test]
async fn content_corroborates_name() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_team, _user, case, run) = fresh_case(&mut conn).await;
    let name_evidence = evidence_id(&mut conn, &case, &run).await;
    let content_evidence = evidence_id(&mut conn, &case, &run).await;
    let from = format!("svc-{}", Uuid::new_v4());
    let to = format!("db-{}", Uuid::new_v4());

    let recorded =
        record_relation(&mut conn, &from, &to, Signal::Name, Some(name_evidence), 1).await;
    let id = match recorded {
        relations::Recorded::Created(id) => id,
        other => panic!("expected Created, got {other:?}"),
    };

    let recorded = record_relation(
        &mut conn,
        &from,
        &to,
        Signal::Content,
        Some(content_evidence),
        1,
    )
    .await;
    assert_eq!(recorded, relations::Recorded::Seen(id));

    let relation = find(&mut conn, id).await;
    assert_eq!(relation.signal, "content");
    assert_eq!(relation.evidence_id, Some(content_evidence));
}

#[tokio::test]
async fn relation_dies_with_its_entity() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_team, _user, case, run) = fresh_case(&mut conn).await;
    let evidence = evidence_id(&mut conn, &case, &run).await;
    let from = format!("svc-{}", Uuid::new_v4());
    let to = format!("db-{}", Uuid::new_v4());

    let recorded = record_relation(&mut conn, &from, &to, Signal::Content, Some(evidence), 1).await;
    let id = match recorded {
        relations::Recorded::Created(id) => id,
        other => panic!("expected Created, got {other:?}"),
    };

    sqlx::query("DELETE FROM entity WHERE name = $1")
        .bind(&from)
        .execute(&mut *conn)
        .await
        .unwrap();

    let all = relations::list(&mut conn).await.unwrap();
    assert!(!all.iter().any(|relation| relation.id == id));
}

#[tokio::test]
async fn evidence_required_unless_human() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let from_name = format!("svc-{}", Uuid::new_v4());
    let to_name = format!("db-{}", Uuid::new_v4());

    // Direct entity inserts keep this test focused on the relation CHECK constraint.
    for (name, kind) in [
        (&from_name, EntityKind::Service),
        (&to_name, EntityKind::Database),
    ] {
        sqlx::query("INSERT INTO entity (name, kind, created_at) VALUES ($1, $2, now())")
            .bind(name)
            .bind(kind.as_str())
            .execute(&mut *conn)
            .await
            .unwrap();
    }

    let from_id: i64 = sqlx::query_scalar("SELECT id FROM entity WHERE name = $1")
        .bind(&from_name)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    let to_id: i64 = sqlx::query_scalar("SELECT id FROM entity WHERE name = $1")
        .bind(&to_name)
        .fetch_one(&mut *conn)
        .await
        .unwrap();

    let insert = |signal: &str| {
        sqlx::query(
            "INSERT INTO entity_relation (
                from_entity_id, kind, to_entity_id, signal, support, evidence_id, origin,
                status, misses_in_a_row, last_seen_at, created_at, updated_at
             ) VALUES ($1, $2, $3, $4, 1, NULL, 'manual', 'proposed', 0, now(), now(), now())",
        )
        .bind(from_id)
        .bind(RelationKind::RunsIn.as_str())
        .bind(to_id)
        .bind(signal)
    };

    let content_error = insert("content").execute(&mut *conn).await.unwrap_err();
    assert!(content_error.to_string().contains("evidence"));

    insert("human").execute(&mut *conn).await.unwrap();
}

#[tokio::test]
async fn failed_sources_lists_tool_error_sources() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let (_team, _user, case, run) = fresh_case(&mut conn).await;

    cases::append_step(
        &mut conn,
        run.id.0,
        "tool_error",
        json!({"source": "logs", "message": "x"}),
    )
    .await
    .unwrap();
    cases::append_step(
        &mut conn,
        run.id.0,
        "tool_error",
        json!({"source": "logs", "message": "x"}),
    )
    .await
    .unwrap();
    cases::append_step(
        &mut conn,
        run.id.0,
        "tool_error",
        json!({"source": "metrics", "message": "x"}),
    )
    .await
    .unwrap();
    cases::append_step(
        &mut conn,
        run.id.0,
        "tool_result",
        json!({"source": "traces", "message": "x"}),
    )
    .await
    .unwrap();
    cases::append_step(&mut conn, run.id.0, "tool_error", json!({"message": "x"}))
        .await
        .unwrap();

    let sources = cases::failed_sources(&mut conn, case.id.0).await.unwrap();
    assert_eq!(sources, vec!["logs", "metrics"]);
}

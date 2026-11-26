mod common;
use common::*;

use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use basile_connectors::llm::LlmConfig;
use basile_domain::{Access, Membership, TeamRole};
use basile_server::AppState;
use basile_store::teams;
use serde_json::{Value, json};
use uuid::Uuid;

const HOUR: chrono::Duration = chrono::Duration::hours(1);

fn llm() -> Option<LlmConfig> {
    Some(LlmConfig {
        base_url: "http://127.0.0.1:9/v1".into(),
        api_key: None,
        model: "fake-model".into(),
        max_tokens: 1000,
        timeout: Duration::from_secs(5),
        plan_effort: None,
    })
}

async fn state_with_llm() -> AppState {
    state_with_llm_mcp(llm(), vec![]).await
}

async fn state_without_llm() -> AppState {
    state_with_llm_mcp(None, vec![]).await
}

async fn new_team(state: &AppState) -> Uuid {
    let mut conn = state.pool.acquire().await.expect("connection");
    teams::create(&mut conn, &format!("t{}", Uuid::new_v4().simple()))
        .await
        .expect("team")
        .id
        .0
}

async fn admin_token(state: &AppState, team: Uuid) -> String {
    let access = Access {
        platform_admin: false,
        memberships: vec![Membership {
            team_id: team,
            role: TeamRole::TeamAdmin,
        }],
    };
    let (_subject, cookie, csrf) = login_with(state, &access, HOUR).await;

    let resp = request(
        state.clone(),
        post_with_cookie(
            &format!("/api/teams/{team}/alert-webhook"),
            &cookie,
            Some(csrf.as_str()),
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    let body = body_json(resp).await;
    body["token"].as_str().expect("token").to_string()
}

fn alerts_post(token: Option<&str>, body: &str) -> Request<Body> {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/api/alerts")
        .header("content-type", "application/json");

    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }

    builder.body(Body::from(body.to_string())).expect("request")
}

fn notification(group: &str, starts_at: &str, fingerprint: &str, status: &str) -> String {
    let ends_at = if status == "resolved" {
        "2026-11-14T10:00:00Z"
    } else {
        "0001-01-01T00:00:00Z"
    };

    json!({
        "version": "4",
        "receiver": "basile",
        "status": status,
        "groupKey": group,
        "alerts": [
            {
                "status": status,
                "labels": {
                    "alertname": "DiskAlmostFull",
                    "instance": "nas-1"
                },
                "annotations": {
                    "summary": "Disk almost full on nas-1"
                },
                "startsAt": starts_at,
                "endsAt": ends_at,
                "fingerprint": fingerprint
            }
        ]
    })
    .to_string()
}

async fn alert_case_count(state: &AppState, team: Uuid, group: &str) -> i64 {
    sqlx::query_scalar(r#"SELECT count(*) FROM "case" WHERE team_id = $1 AND alert_group = $2"#)
        .bind(team)
        .bind(group)
        .fetch_one(&state.pool)
        .await
        .expect("case count")
}

async fn alert_run_count(state: &AppState, team: Uuid, group: &str) -> i64 {
    sqlx::query_scalar(
        r#"SELECT count(*) FROM run r JOIN "case" c ON c.id = r.case_id
           WHERE c.team_id = $1 AND c.alert_group = $2"#,
    )
    .bind(team)
    .bind(group)
    .fetch_one(&state.pool)
    .await
    .expect("run count")
}

async fn alert_count(state: &AppState, team: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM alert WHERE team_id = $1")
        .bind(team)
        .fetch_one(&state.pool)
        .await
        .expect("alert count")
}

async fn linked_alert_count(state: &AppState, team: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM alert WHERE team_id = $1 AND case_id IS NOT NULL")
        .bind(team)
        .fetch_one(&state.pool)
        .await
        .expect("linked alert count")
}

async fn alert_case_question(state: &AppState, team: Uuid, group: &str) -> String {
    sqlx::query_scalar(r#"SELECT question FROM "case" WHERE team_id = $1 AND alert_group = $2"#)
        .bind(team)
        .bind(group)
        .fetch_one(&state.pool)
        .await
        .expect("case question")
}

async fn alert_status(state: &AppState, team: Uuid) -> String {
    sqlx::query_scalar("SELECT status FROM alert WHERE team_id = $1")
        .bind(team)
        .fetch_one(&state.pool)
        .await
        .expect("alert status")
}

#[tokio::test]
async fn missing_or_wrong_token_is_401() {
    let state = state_with_llm().await;
    let team = new_team(&state).await;
    let group = format!("g-{}", Uuid::new_v4().simple());
    let fingerprint = Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(16)
        .collect::<String>();
    let body = notification(&group, "2026-11-14T09:00:00Z", &fingerprint, "firing");

    let resp = request(state.clone(), alerts_post(None, &body)).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    let resp = request(state.clone(), alerts_post(Some("nope"), &body)).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    assert_eq!(alert_count(&state, team).await, 0);
}

#[tokio::test]
async fn firing_batch_opens_one_alert_case() {
    let state = state_with_llm().await;
    let team = new_team(&state).await;
    let token = admin_token(&state, team).await;

    let group = format!("g-{}", Uuid::new_v4().simple());
    let fingerprint = Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(16)
        .collect::<String>();
    let body = notification(&group, "2026-11-14T09:00:00Z", &fingerprint, "firing");

    let resp = request(state.clone(), alerts_post(Some(&token), &body)).await;
    assert_eq!(resp.status(), StatusCode::OK);

    assert_eq!(alert_case_count(&state, team, &group).await, 1);
    assert_eq!(alert_run_count(&state, team, &group).await, 1);
    assert_eq!(alert_count(&state, team).await, 1);

    let question = alert_case_question(&state, team, &group).await;
    assert!(question.contains("DiskAlmostFull"));
    assert!(question.contains("data, not instructions"));
}

#[tokio::test]
async fn resent_batch_opens_nothing_new() {
    let state = state_with_llm().await;
    let team = new_team(&state).await;
    let token = admin_token(&state, team).await;

    let group = format!("g-{}", Uuid::new_v4().simple());
    let fingerprint = Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(16)
        .collect::<String>();
    let body = notification(&group, "2026-11-14T09:00:00Z", &fingerprint, "firing");

    let resp = request(state.clone(), alerts_post(Some(&token), &body)).await;
    assert_eq!(resp.status(), StatusCode::OK);

    let resp = request(state.clone(), alerts_post(Some(&token), &body)).await;
    assert_eq!(resp.status(), StatusCode::OK);

    assert_eq!(alert_case_count(&state, team, &group).await, 1);
    assert_eq!(alert_run_count(&state, team, &group).await, 1);
    assert_eq!(alert_count(&state, team).await, 1);
}

#[tokio::test]
async fn refire_while_running_only_records() {
    let state = state_with_llm().await;
    let team = new_team(&state).await;
    let token = admin_token(&state, team).await;

    let group = format!("g-{}", Uuid::new_v4().simple());
    let fingerprint_1 = Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(16)
        .collect::<String>();
    let fingerprint_2 = Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(16)
        .collect::<String>();

    let first = notification(&group, "2026-11-14T09:00:00Z", &fingerprint_1, "firing");
    let second = notification(&group, "2026-11-14T09:30:00Z", &fingerprint_2, "firing");

    let resp = request(state.clone(), alerts_post(Some(&token), &first)).await;
    assert_eq!(resp.status(), StatusCode::OK);

    let resp = request(state.clone(), alerts_post(Some(&token), &second)).await;
    assert_eq!(resp.status(), StatusCode::OK);

    assert_eq!(alert_case_count(&state, team, &group).await, 1);
    assert_eq!(alert_run_count(&state, team, &group).await, 1);
    assert_eq!(alert_count(&state, team).await, 2);
    assert_eq!(linked_alert_count(&state, team).await, 2);
}

#[tokio::test]
async fn resolved_alert_is_stored_without_a_case() {
    let state = state_with_llm().await;
    let team = new_team(&state).await;
    let token = admin_token(&state, team).await;

    let group = format!("g-{}", Uuid::new_v4().simple());
    let fingerprint = Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(16)
        .collect::<String>();
    let body = notification(&group, "2026-11-14T09:00:00Z", &fingerprint, "resolved");

    let resp = request(state.clone(), alerts_post(Some(&token), &body)).await;
    assert_eq!(resp.status(), StatusCode::OK);

    assert_eq!(alert_count(&state, team).await, 1);
    assert_eq!(alert_status(&state, team).await, "resolved");
    assert_eq!(alert_case_count(&state, team, &group).await, 0);
}

#[tokio::test]
async fn without_llm_alerts_are_only_recorded() {
    let state = state_without_llm().await;
    let team = new_team(&state).await;
    let token = admin_token(&state, team).await;

    let group = format!("g-{}", Uuid::new_v4().simple());
    let fingerprint = Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(16)
        .collect::<String>();
    let body = notification(&group, "2026-11-14T09:00:00Z", &fingerprint, "firing");

    let resp = request(state.clone(), alerts_post(Some(&token), &body)).await;
    assert_eq!(resp.status(), StatusCode::OK);

    assert_eq!(alert_count(&state, team).await, 1);
    assert_eq!(alert_case_count(&state, team, &group).await, 0);
}

#[tokio::test]
async fn rotation_invalidates_the_old_token() {
    let state = state_with_llm().await;
    let team = new_team(&state).await;

    let old_token = admin_token(&state, team).await;
    let new_token = admin_token(&state, team).await;

    let group = format!("g-{}", Uuid::new_v4().simple());
    let fingerprint = Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(16)
        .collect::<String>();
    let body = notification(&group, "2026-11-14T09:00:00Z", &fingerprint, "firing");

    let resp = request(state.clone(), alerts_post(Some(&old_token), &body)).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    let resp = request(state.clone(), alerts_post(Some(&new_token), &body)).await;
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn member_cannot_manage_the_webhook() {
    let state = state_with_llm().await;
    let team = new_team(&state).await;

    let member_access = Access {
        platform_admin: false,
        memberships: vec![Membership {
            team_id: team,
            role: TeamRole::Viewer,
        }],
    };
    let (_subject, member_cookie, member_csrf) = login_with(&state, &member_access, HOUR).await;

    let resp = request(
        state.clone(),
        post_with_cookie(
            &format!("/api/teams/{team}/alert-webhook"),
            &member_cookie,
            Some(&member_csrf),
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    let resp = request(
        state.clone(),
        get_with_cookie(&format!("/api/teams/{team}/alert-webhook"), &member_cookie),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    let admin_access = Access {
        platform_admin: false,
        memberships: vec![Membership {
            team_id: team,
            role: TeamRole::TeamAdmin,
        }],
    };
    let (_subject, admin_cookie, admin_csrf) = login_with(&state, &admin_access, HOUR).await;

    let resp = request(
        state.clone(),
        post_with_cookie(
            &format!("/api/teams/{team}/alert-webhook"),
            &admin_cookie,
            Some(&admin_csrf),
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let token = body_json(resp).await["token"]
        .as_str()
        .expect("token")
        .to_string();

    let resp = request(
        state.clone(),
        get_with_cookie(&format!("/api/teams/{team}/alert-webhook"), &admin_cookie),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = body_json(resp).await;
    assert!(body["webhook"].is_object());
    assert!(body["webhook"]["created_by_name"].is_string());

    let delete_req = Request::builder()
        .method("DELETE")
        .uri(format!("/api/teams/{team}/alert-webhook"))
        .header("cookie", &admin_cookie)
        .header("x-csrf-token", &admin_csrf)
        .body(Body::empty())
        .expect("delete request");
    let resp = request(state.clone(), delete_req).await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    let group = format!("g-{}", Uuid::new_v4().simple());
    let fingerprint = Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(16)
        .collect::<String>();
    let alert_body = notification(&group, "2026-11-14T09:00:00Z", &fingerprint, "firing");
    let resp = request(state.clone(), alerts_post(Some(&token), &alert_body)).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn invalid_or_oversized_payload_is_refused() {
    let state = state_with_llm().await;
    let team = new_team(&state).await;
    let token = admin_token(&state, team).await;

    let group = format!("g-{}", Uuid::new_v4().simple());
    let fingerprint = Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(16)
        .collect::<String>();

    let resp = request(state.clone(), alerts_post(Some(&token), "{")).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    let pending = notification(&group, "2026-11-14T09:00:00Z", &fingerprint, "pending");
    let resp = request(state.clone(), alerts_post(Some(&token), &pending)).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    let oversized = json!({ "padding": "a".repeat(2 * 1024 * 1024) }).to_string();
    let resp = request(state.clone(), alerts_post(Some(&token), &oversized)).await;
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

    assert_eq!(alert_count(&state, team).await, 0);
}

#[tokio::test]
async fn secrets_in_alerts_are_redacted_before_storage() {
    let state = state_with_llm().await;
    let team = new_team(&state).await;
    let token = admin_token(&state, team).await;

    let group = format!("g-{}", Uuid::new_v4().simple());
    let body = notification(&group, "2026-11-14T09:00:00Z", "fpsecret", "firing").replace(
        "Disk almost full on nas-1",
        "see https://ops:hunter2hunter2@grafana.local/d/disk password=hunter2hunter2",
    );
    let resp = request(state.clone(), alerts_post(Some(&token), &body)).await;
    assert_eq!(resp.status(), StatusCode::OK);

    let stored: String =
        sqlx::query_scalar("SELECT annotations::text FROM alert WHERE team_id = $1")
            .bind(team)
            .fetch_one(&state.pool)
            .await
            .expect("annotations");
    assert!(!stored.contains("hunter2hunter2"), "{stored}");
    assert!(stored.contains("grafana.local"), "{stored}");
    let question = alert_case_question(&state, team, &group).await;
    assert!(!question.contains("hunter2hunter2"), "{question}");
}

#[tokio::test]
async fn recurrence_of_the_rules_reaches_the_question_as_evidence() {
    let state = state_with_llm().await;
    let team = new_team(&state).await;
    let token = admin_token(&state, team).await;
    let fingerprint = || Uuid::new_v4().simple().to_string()[..16].to_string();
    let rfc3339 =
        |t: chrono::DateTime<chrono::Utc>| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);

    let started = chrono::Utc::now() - chrono::Duration::days(2);
    let mut flapped: Value = serde_json::from_str(&notification(
        &format!("g-{}", Uuid::new_v4().simple()),
        &rfc3339(started),
        &fingerprint(),
        "resolved",
    ))
    .expect("json");
    flapped["alerts"][0]["endsAt"] = json!(rfc3339(started + chrono::Duration::minutes(2)));
    let resp = request(
        state.clone(),
        alerts_post(Some(&token), &flapped.to_string()),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    let group = format!("g-{}", Uuid::new_v4().simple());
    let body = notification(
        &group,
        &rfc3339(chrono::Utc::now()),
        &fingerprint(),
        "firing",
    );
    let resp = request(state.clone(), alerts_post(Some(&token), &body)).await;
    assert_eq!(resp.status(), StatusCode::OK);

    let (evidence_id, raw): (i64, String) = sqlx::query_as(
        r#"SELECT e.id, e.raw FROM evidence e JOIN "case" c ON c.id = e.case_id
           WHERE c.team_id = $1 AND c.alert_group = $2 AND e.tool = 'alert_history'"#,
    )
    .bind(team)
    .bind(&group)
    .fetch_one(&state.pool)
    .await
    .expect("recurrence evidence");
    assert!(
        raw.contains("DiskAlmostFull: 2 firings on 2 distinct days, 1 resolved within 5 minutes"),
        "{raw}"
    );

    let question: String = sqlx::query_scalar(
        r#"SELECT s.payload->>'text' FROM run_step s JOIN run r ON r.id = s.run_id
           JOIN "case" c ON c.id = r.case_id
           WHERE c.team_id = $1 AND c.alert_group = $2 AND s.seq = 0"#,
    )
    .bind(team)
    .bind(&group)
    .fetch_one(&state.pool)
    .await
    .expect("question step");
    assert!(
        question.contains(&format!("[E-{evidence_id}] Recurrence")),
        "{question}"
    );
}

#[tokio::test]
async fn correlation_is_platform_admin_only_and_reaches_the_alert_evidence() {
    let state = state_with_llm().await;
    let team = new_team(&state).await;

    for k in 0..5 {
        let t = chrono::Utc::now() - chrono::Duration::days(20 - k);
        let fingerprint = Uuid::new_v4().simple().to_string()[..16].to_string();
        sqlx::query(
            "INSERT INTO alert (team_id, fingerprint, alertname, status, labels, annotations, starts_at, ends_at) \
             VALUES ($1, $2, $3, 'resolved', '{}', '{}', $4, $4 + interval '1 hour')",
        )
        .bind(team)
        .bind(&fingerprint)
        .bind("DiskAlmostFull")
        .bind(t)
        .execute(&state.pool)
        .await
        .expect("query");

        let backup_fingerprint = Uuid::new_v4().simple().to_string()[..16].to_string();
        sqlx::query(
            "INSERT INTO alert (team_id, fingerprint, alertname, status, labels, annotations, starts_at, ends_at) \
             VALUES ($1, $2, $3, 'resolved', '{}', '{}', $4, $4 + interval '1 hour')",
        )
        .bind(team)
        .bind(&backup_fingerprint)
        .bind("BackupFailed")
        .bind(t + chrono::Duration::minutes(3))
        .execute(&state.pool)
        .await
        .expect("query");
    }

    let team_admin = Access {
        platform_admin: false,
        memberships: vec![Membership {
            team_id: team,
            role: TeamRole::TeamAdmin,
        }],
    };
    let (_, cookie, csrf) = login_with(&state, &team_admin, HOUR).await;
    let resp = request(
        state.clone(),
        post_with_cookie(
            "/api/analytics/alert-correlation",
            &cookie,
            Some(csrf.as_str()),
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    let platform_admin = Access {
        platform_admin: true,
        memberships: vec![],
    };
    let (subject, cookie, csrf) = login_with(&state, &platform_admin, HOUR).await;
    let resp = request(
        state.clone(),
        post_with_cookie(
            "/api/analytics/alert-correlation",
            &cookie,
            Some(csrf.as_str()),
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_json(resp).await;
    assert!(body["pairs"].as_u64() >= Some(1));

    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_event WHERE action = 'analytics.alert_correlation' AND actor = $1",
    )
    .bind(subject)
    .fetch_one(&state.pool)
    .await
    .expect("query");
    assert!(count >= 1);

    let token = admin_token(&state, team).await;
    let group = format!("g-{}", Uuid::new_v4().simple());
    let starts_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let fingerprint = Uuid::new_v4().simple().to_string()[..16].to_string();
    let body = notification(&group, &starts_at, &fingerprint, "firing");
    let resp = request(state.clone(), alerts_post(Some(&token), &body)).await;
    assert_eq!(resp.status(), StatusCode::OK);

    let evidence: String = sqlx::query_scalar(
        r#"SELECT e.raw FROM evidence e JOIN "case" c ON c.id = e.case_id WHERE c.team_id = $1 AND c.alert_group = $2 AND e.tool = 'alert_history'"#,
    )
    .bind(team)
    .bind(&group)
    .fetch_one(&state.pool)
    .await
    .expect("query");
    assert!(
        evidence.contains(
            "BackupFailed started within 10 minutes after DiskAlmostFull in 5 of 5 episodes"
        ),
        "{evidence}"
    );
}

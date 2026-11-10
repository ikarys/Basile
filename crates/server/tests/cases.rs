mod common;

use std::time::Duration;

use alert_sleuth_connectors::llm::LlmConfig;
use alert_sleuth_domain::run::{Budget, RunStatus};
use alert_sleuth_domain::{Access, Membership, TeamRole};
use alert_sleuth_server::AppState;
use alert_sleuth_store::cases::{self, NewEvidence};
use alert_sleuth_store::teams;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::*;
use serde_json::{Value, json};
use uuid::Uuid;

const HOUR: chrono::Duration = chrono::Duration::hours(1);
const MARKER: &str = "RAW-ONLY-MARKER-7731";

struct Session {
    subject: String,
    cookie: String,
    csrf: String,
}

async fn state_llm(llm: bool) -> AppState {
    let config = llm.then(|| LlmConfig {
        base_url: "http://127.0.0.1:9/v1".into(),
        api_key: None,
        model: "fake-model".into(),
        max_tokens: 1000,
        timeout: Duration::from_secs(5),
    });
    state_with_llm_mcp(config, vec![]).await
}

async fn team(state: &AppState) -> Uuid {
    let mut conn = state.pool.acquire().await.expect("connection");
    teams::create(&mut conn, &format!("t{}", Uuid::new_v4().simple()))
        .await
        .expect("team")
        .id
        .0
}

async fn member(state: &AppState, team: Uuid, role: TeamRole) -> Session {
    let access = Access {
        platform_admin: false,
        memberships: vec![Membership {
            team_id: team,
            role,
        }],
    };
    let (subject, cookie, csrf) = login_with(state, &access, HOUR).await;
    Session {
        subject,
        cookie,
        csrf,
    }
}

async fn user_id(state: &AppState, subject: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM app_user WHERE subject = $1")
        .bind(subject)
        .fetch_one(&state.pool)
        .await
        .expect("user id")
}

/// A case with its run in `team`, a second step, and one evidence row holding MARKER.
async fn seed(state: &AppState, team: Uuid, owner: &Session) -> (Uuid, Uuid, i64) {
    let mut conn = state.pool.acquire().await.expect("connection");
    let (case, run) = cases::create(
        &mut conn,
        team,
        "why is checkout slow?",
        &[],
        user_id(state, &owner.subject).await,
        json!([]),
        serde_json::to_value(Budget::DEFAULT).expect("budget"),
    )
    .await
    .expect("case");
    let evidence = cases::add_evidence(
        &mut conn,
        NewEvidence {
            case_id: case.id.0,
            run_id: run.id.0,
            source: "src".into(),
            tool: "search".into(),
            arguments: json!({}),
            raw: format!("log line {MARKER}"),
            raw_sha256: "0".repeat(64),
            raw_chars: 20,
            truncated: false,
            compact: "log line".into(),
            admission: "admitted".into(),
        },
    )
    .await
    .expect("evidence");
    cases::append_step(
        &mut conn,
        run.id.0,
        "tool_result",
        json!({ "evidence_id": evidence, "raw_chars": 20, "truncated": false }),
    )
    .await
    .expect("step");
    (case.id.0, run.id.0, evidence)
}

async fn finish(state: &AppState, run: Uuid) {
    let mut conn = state.pool.acquire().await.expect("connection");
    cases::set_run_state(
        &mut conn,
        run,
        RunStatus::Succeeded,
        json!({}),
        Some("done"),
        None,
        None,
    )
    .await
    .expect("finish");
}

async fn audit_count(state: &AppState, actor: &str, action: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit_event WHERE actor = $1 AND action = $2")
        .bind(actor)
        .bind(action)
        .fetch_one(&state.pool)
        .await
        .expect("audit count")
}

fn post_json(path: &str, who: &Session, csrf: bool, body: &Value) -> Request<Body> {
    let mut builder = Request::builder()
        .method("POST")
        .uri(path)
        .header("cookie", &who.cookie)
        .header("content-type", "application/json");
    if csrf {
        builder = builder.header("x-csrf-token", &who.csrf);
    }
    builder
        .body(Body::from(body.to_string()))
        .expect("build request")
}

async fn open_case(state: &AppState, who: &Session, team: Uuid, question: &str) -> StatusCode {
    let body = json!({ "team_id": team, "question": question });
    request(state.clone(), post_json("/api/cases", who, true, &body))
        .await
        .status()
}

#[tokio::test]
async fn viewer_cannot_open_case() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let viewer = member(&state, team, TeamRole::Viewer).await;

    assert_eq!(
        open_case(&state, &viewer, team, "why?").await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        audit_count(&state, &viewer.subject, "access.denied").await,
        1
    );
}

#[tokio::test]
async fn operator_opens_case_and_job_is_queued() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let operator = member(&state, team, TeamRole::Operator).await;
    let body = json!({ "team_id": team, "question": "  why is it slow?  " });

    let response = request(
        state.clone(),
        post_json("/api/cases", &operator, true, &body),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let id: Uuid = body_json(response).await["id"]
        .as_str()
        .and_then(|id| id.parse().ok())
        .expect("case id");

    let case = cases::get(&mut state.pool.acquire().await.expect("conn"), id)
        .await
        .expect("get")
        .expect("case exists");
    assert_eq!(case.question.0, "why is it slow?");
    assert_eq!(audit_count(&state, &operator.subject, "case.open").await, 1);
    let details: (String, Value) = sqlx::query_as(
        "SELECT target, details FROM audit_event WHERE actor = $1 AND action = 'case.open'",
    )
    .bind(&operator.subject)
    .fetch_one(&state.pool)
    .await
    .expect("audit row");
    assert_eq!(details.0, id.to_string());
    assert!(!details.1.to_string().contains("slow"));
    let queued: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM job WHERE kind = 'detective.run' AND status = 'queued' \
         AND payload->>'run_id' IN (SELECT id::text FROM run WHERE case_id = $1)",
    )
    .bind(id)
    .fetch_one(&state.pool)
    .await
    .expect("job count");
    assert_eq!(queued, 1);
}

#[tokio::test]
async fn open_case_requires_csrf() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let operator = member(&state, team, TeamRole::Operator).await;
    let body = json!({ "team_id": team, "question": "why?" });

    let response = request(state, post_json("/api/cases", &operator, false, &body)).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn open_case_rejects_empty_and_oversized_question() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let operator = member(&state, team, TeamRole::Operator).await;

    for question in ["", "   ", &"x".repeat(4001)] {
        assert_eq!(
            open_case(&state, &operator, team, question).await,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        open_case(&state, &operator, team, &"é".repeat(4000)).await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn open_case_without_llm_is_400() {
    let state = state_llm(false).await;
    let team = team(&state).await;
    let operator = member(&state, team, TeamRole::Operator).await;
    let body = json!({ "team_id": team, "question": "why?" });

    let response = request(state, post_json("/api/cases", &operator, true, &body)).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body_json(response).await["error"], "llm_not_configured");
}

#[tokio::test]
async fn other_team_cannot_read_case_or_evidence() {
    let state = state_llm(true).await;
    let (team_a, team_b) = (team(&state).await, team(&state).await);
    let owner = member(&state, team_a, TeamRole::Operator).await;
    let (case, _, evidence) = seed(&state, team_a, &owner).await;
    let outsider = member(&state, team_b, TeamRole::Operator).await;

    for path in [
        format!("/api/cases/{case}"),
        format!("/api/evidence/{evidence}"),
        format!("/api/cases/{case}/events"),
    ] {
        let response = request(state.clone(), get_with_cookie(&path, &outsider.cookie)).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(
        audit_count(&state, &outsider.subject, "access.denied").await,
        3
    );

    let cancel = post_with_cookie(
        &format!("/api/cases/{case}/cancel"),
        &outsider.cookie,
        Some(&outsider.csrf),
    );
    assert_eq!(
        request(state.clone(), cancel).await.status(),
        StatusCode::FORBIDDEN
    );

    let unknown = format!("/api/cases/{}", Uuid::new_v4());
    let response = request(state, get_with_cookie(&unknown, &outsider.cookie)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn malformed_ids_do_not_panic() {
    let state = state_llm(true).await;
    let viewer = member(&state, team(&state).await, TeamRole::Viewer).await;
    for path in ["/api/cases/nope", "/api/evidence/nope", "/api/evidence/1.5"] {
        let response = request(state.clone(), get_with_cookie(path, &viewer.cookie)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
    }
    let response = request(state, get_with_cookie("/api/evidence/-1", &viewer.cookie)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn admin_opening_case_for_unknown_team_is_404() {
    let state = state_llm(true).await;
    let (subject, cookie, csrf) = login(&state, &["admin"], HOUR).await;
    let admin = Session {
        subject,
        cookie,
        csrf,
    };
    assert_eq!(
        open_case(&state, &admin, Uuid::new_v4(), "why?").await,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn list_shows_only_own_teams() {
    let state = state_llm(true).await;
    let (team_a, team_b) = (team(&state).await, team(&state).await);
    let a = member(&state, team_a, TeamRole::Viewer).await;
    let b = member(&state, team_b, TeamRole::Viewer).await;
    let (case_a, ..) = seed(&state, team_a, &a).await;
    let (case_b, ..) = seed(&state, team_b, &b).await;

    let listed = body_json(request(state.clone(), get_with_cookie("/api/cases", &a.cookie)).await)
        .await
        .to_string();
    assert!(listed.contains(&case_a.to_string()));
    assert!(!listed.contains(&case_b.to_string()));
    let name_a = {
        let mut conn = state.pool.acquire().await.expect("connection");
        teams::list(&mut conn)
            .await
            .expect("teams")
            .into_iter()
            .find(|t| t.id.0 == team_a)
            .expect("exists")
            .name
            .to_string()
    };
    assert!(
        listed.contains(&format!("\"team_name\":\"{name_a}\"")),
        "{listed}"
    );

    let (_, admin_cookie, _) = login(&state, &["admin"], HOUR).await;
    let all = body_json(request(state, get_with_cookie("/api/cases", &admin_cookie)).await)
        .await
        .to_string();
    assert!(all.contains(&case_a.to_string()) && all.contains(&case_b.to_string()));
}

#[tokio::test]
async fn events_resume_after_last_event_id() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let viewer = member(&state, team, TeamRole::Viewer).await;
    let (case, run, _) = seed(&state, team, &viewer).await;
    finish(&state, run).await;

    let request_with = |last: Option<&str>| {
        let mut builder = Request::builder()
            .uri(format!("/api/cases/{case}/events"))
            .header("cookie", &viewer.cookie);
        if let Some(last) = last {
            builder = builder.header("last-event-id", last);
        }
        builder.body(Body::empty()).expect("build request")
    };

    let response = request(state.clone(), request_with(Some("0"))).await;
    assert_eq!(response.status(), StatusCode::OK);
    let text = body_text(response).await;
    assert!(text.contains("id: 1"), "{text}");
    assert!(!text.contains("id: 0"), "{text}");
    assert!(text.contains("event: end"), "{text}");

    for bad in [None, Some("garbage")] {
        let text = body_text(request(state.clone(), request_with(bad)).await).await;
        assert!(text.contains("id: 0") && text.contains("id: 1"), "{text}");
    }
}

#[tokio::test]
async fn steps_never_carry_raw_tool_output() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let viewer = member(&state, team, TeamRole::Viewer).await;
    let (case, run, evidence) = seed(&state, team, &viewer).await;
    let mut conn = state.pool.acquire().await.expect("connection");
    cases::append_step(
        &mut conn,
        run,
        "tool_result",
        json!({
            "evidence_id": evidence,
            "raw": MARKER,
            "compact": MARKER,
            "extra": { "nested": MARKER },
        }),
    )
    .await
    .expect("hostile step");
    drop(conn);
    finish(&state, run).await;

    let detail = body_text(
        request(
            state.clone(),
            get_with_cookie(&format!("/api/cases/{case}"), &viewer.cookie),
        )
        .await,
    )
    .await;
    assert!(detail.contains("tool_result") && detail.contains("log line"));
    assert!(!detail.contains(MARKER), "{detail}");
    assert!(!detail.contains("raw_sha256"));

    let events = body_text(
        request(
            state.clone(),
            get_with_cookie(&format!("/api/cases/{case}/events"), &viewer.cookie),
        )
        .await,
    )
    .await;
    assert!(events.contains("tool_result"));
    assert!(!events.contains(MARKER), "{events}");

    let one = body_json(
        request(
            state,
            get_with_cookie(&format!("/api/evidence/{evidence}"), &viewer.cookie),
        )
        .await,
    )
    .await;
    assert!(one["raw"].as_str().expect("raw").contains(MARKER));
    assert_eq!(one["raw_sha256"], "0".repeat(64));
}

#[tokio::test]
async fn cancel_on_finished_run_is_409() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let operator = member(&state, team, TeamRole::Operator).await;
    let viewer = member(&state, team, TeamRole::Viewer).await;
    let (case, run, _) = seed(&state, team, &operator).await;
    let cancel = |who: &Session| {
        post_with_cookie(
            &format!("/api/cases/{case}/cancel"),
            &who.cookie,
            Some(&who.csrf),
        )
    };

    assert_eq!(
        request(state.clone(), cancel(&viewer)).await.status(),
        StatusCode::FORBIDDEN
    );
    assert!(
        request(state.clone(), cancel(&operator))
            .await
            .status()
            .is_success()
    );
    assert_eq!(
        audit_count(&state, &operator.subject, "run.cancel").await,
        1
    );

    finish(&state, run).await;
    let response = request(state, cancel(&operator)).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(body_json(response).await["error"], "already_finished");
}

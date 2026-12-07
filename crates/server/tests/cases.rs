mod common;

use std::time::Duration;

use basile_connectors::llm::LlmConfig;
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use basile_domain::run::{Budget, RunStatus};
use basile_domain::tools::{Layer, Switches, ToolCategory};
use basile_domain::{Access, Membership, TeamRole};
use basile_precinct::run;
use basile_server::AppState;
use basile_store::cases::{self, NewEvidence};
use basile_store::{teams, tool_policy};
use common::*;
use serde_json::{Value, json};
use uuid::Uuid;

const HOUR: time::Duration = time::Duration::hours(1);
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
        plan_effort: None,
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
        None,
        user_id(state, &owner.subject).await,
        json!([]),
        serde_json::to_value(Budget::DEFAULT).expect("budget"),
        "",
        false,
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
            via_unverified: false,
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
async fn open_case_keeps_the_asker_offset_and_refuses_an_impossible_one() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let operator = member(&state, team, TeamRole::Operator).await;

    for offset in [-841, 841] {
        let body = json!({ "team_id": team, "question": "why?", "utc_offset": offset });
        let response = request(
            state.clone(),
            post_json("/api/cases", &operator, true, &body),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{offset}");
    }

    let body = json!({ "team_id": team, "question": "why?", "utc_offset": 60 });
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
    let offset: Value = sqlx::query_scalar(
        "SELECT payload->'utc_offset' FROM run_step WHERE kind = 'question' \
         AND run_id IN (SELECT id FROM run WHERE case_id = $1)",
    )
    .bind(id)
    .fetch_one(&state.pool)
    .await
    .expect("question step");
    assert_eq!(offset, json!(60));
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
    for (kind, visible) in [
        ("fetch", json!({ "evidence_id": evidence, "tool": "query" })),
        (
            "brief",
            json!({ "text": "1 error [E-1]", "evidence_ids": [evidence] }),
        ),
        (
            "plan",
            json!({ "plan": { "entities": [] }, "refused": null }),
        ),
    ] {
        let mut payload = visible;
        payload["raw"] = json!(MARKER);
        payload["text"] = payload.get("text").cloned().unwrap_or(json!(MARKER));
        cases::append_step(&mut conn, run, kind, payload)
            .await
            .expect("hostile pipeline step");
    }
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
    assert!(detail.contains("1 error [E-1]") && detail.contains("\"tool\":\"query\""));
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

// ---- case deletion ----

fn delete_with_cookie(path: &str, cookie: &str, csrf: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder()
        .method("DELETE")
        .uri(path)
        .header("cookie", cookie);
    if let Some(csrf) = csrf {
        builder = builder.header("x-csrf-token", csrf);
    }
    builder.body(Body::empty()).expect("build request")
}

async fn admin_session(state: &AppState) -> Session {
    let (subject, cookie, csrf) = login(state, &["admin"], HOUR).await;
    Session {
        subject,
        cookie,
        csrf,
    }
}

#[tokio::test]
async fn admin_deletes_case_and_it_is_audited() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let operator = member(&state, team, TeamRole::Operator).await;
    let admin = admin_session(&state).await;
    let (case, run, evidence) = seed(&state, team, &operator).await;
    finish(&state, run).await;

    let response = request(
        state.clone(),
        delete_with_cookie(
            &format!("/api/cases/{case}"),
            &admin.cookie,
            Some(&admin.csrf),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let mut conn = state.pool.acquire().await.expect("connection");
    assert!(cases::get(&mut conn, case).await.expect("get").is_none());
    assert!(
        cases::runs_for_case(&mut conn, case)
            .await
            .expect("runs")
            .is_empty()
    );
    assert!(
        cases::get_evidence(&mut conn, evidence)
            .await
            .expect("evidence")
            .is_none()
    );
    drop(conn);

    assert_eq!(
        request(
            state.clone(),
            get_with_cookie(&format!("/api/cases/{case}"), &admin.cookie)
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(audit_count(&state, &admin.subject, "case.deleted").await, 1);
}

#[tokio::test]
async fn non_admin_cannot_delete_case() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let team_admin = member(&state, team, TeamRole::TeamAdmin).await;
    let (case, run, _) = seed(&state, team, &team_admin).await;
    finish(&state, run).await;

    let response = request(
        state.clone(),
        delete_with_cookie(
            &format!("/api/cases/{case}"),
            &team_admin.cookie,
            Some(&team_admin.csrf),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        audit_count(&state, &team_admin.subject, "access.denied").await,
        1
    );

    let mut conn = state.pool.acquire().await.expect("connection");
    assert!(cases::get(&mut conn, case).await.expect("get").is_some());
}

#[tokio::test]
async fn delete_unknown_case_is_404() {
    let state = state_llm(true).await;
    let admin = admin_session(&state).await;

    let response = request(
        state,
        delete_with_cookie(
            &format!("/api/cases/{}", Uuid::new_v4()),
            &admin.cookie,
            Some(&admin.csrf),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn delete_with_running_run_is_409() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let operator = member(&state, team, TeamRole::Operator).await;
    let admin = admin_session(&state).await;
    let (case, _, _) = seed(&state, team, &operator).await;
    // The seeded run is still queued: not finished, so the case is busy.

    let response = request(
        state.clone(),
        delete_with_cookie(
            &format!("/api/cases/{case}"),
            &admin.cookie,
            Some(&admin.csrf),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(body_json(response).await["error"], "run_in_progress");

    let mut conn = state.pool.acquire().await.expect("connection");
    assert!(cases::get(&mut conn, case).await.expect("get").is_some());
}

/// Two configured sources: `fake`, shared with a new team through a read-only layer, and `other`,
/// configured but with no team layer. The scripted model concludes at once.
struct Connectors {
    state: AppState,
    team: Uuid,
    operator: Session,
    source: String,
    mcp_calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    llm: std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
}

async fn connectors() -> Connectors {
    let source = format!("s{}", Uuid::new_v4().simple());
    let tools = json!([{
        "name": "search",
        "description": "Search things",
        "inputSchema": { "type": "object" },
        "annotations": { "readOnlyHint": true },
    }]);
    let (url, mcp_calls) = start_fake_mcp(tools, Default::default()).await;
    let (llm_url, llm) = start_scripted_llm(vec![json!({ "content": "nothing found" })]).await;
    let servers = basile_connectors::mcp::from_yaml(
        &format!(
            "servers:\n  - id: {source}\n    name: Fake\n    url: {url}\n  \
             - id: o{source}\n    name: Other\n    url: {url}\n"
        ),
        |_| None,
    )
    .expect("servers");
    let state = state_with_llm_mcp(
        Some(LlmConfig {
            base_url: llm_url,
            api_key: None,
            model: "fake-model".into(),
            max_tokens: 1000,
            timeout: Duration::from_secs(20),
            plan_effort: None,
        }),
        servers,
    )
    .await;
    let team = team(&state).await;
    let mut conn = state.pool.acquire().await.expect("connection");
    tool_policy::sync_catalog(&mut conn, &source, &[("search".into(), ToolCategory::Read)])
        .await
        .expect("catalog");
    let layer = Layer {
        switches: Switches {
            read: true,
            write: false,
            destructive: false,
        },
        overrides: BTreeMap::new(),
    };
    tool_policy::set_layer(&mut conn, None, &source, &layer)
        .await
        .expect("ceiling");
    tool_policy::set_layer(&mut conn, Some(team), &source, &layer)
        .await
        .expect("team layer");
    drop(conn);
    let operator = member(&state, team, TeamRole::Operator).await;
    Connectors {
        state,
        team,
        operator,
        source,
        mcp_calls,
        llm,
    }
}

async fn open_with(fx: &Connectors, connectors: Value) -> axum::response::Response {
    let body = json!({ "team_id": fx.team, "question": "why?", "connectors": connectors });
    request(
        fx.state.clone(),
        post_json("/api/cases", &fx.operator, true, &body),
    )
    .await
}

async fn case_count(fx: &Connectors) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM \"case\" WHERE team_id = $1")
        .bind(fx.team)
        .fetch_one(&fx.state.pool)
        .await
        .expect("case count")
}

#[tokio::test]
async fn connectors_list_only_usable_sources() {
    let fx = connectors().await;
    let path = format!("/api/teams/{}/connectors", fx.team);
    let listed = body_json(
        request(
            fx.state.clone(),
            get_with_cookie(&path, &fx.operator.cookie),
        )
        .await,
    )
    .await;
    assert_eq!(
        listed,
        json!([{ "id": fx.source, "name": "Fake", "oauth": false }])
    );

    let viewer = member(&fx.state, fx.team, TeamRole::Viewer).await;
    let response = request(fx.state.clone(), get_with_cookie(&path, &viewer.cookie)).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn opening_with_an_unknown_connector_is_refused() {
    let fx = connectors().await;
    let too_many = json!([fx.source, "a", "b"]);
    for refused in [json!(["nope"]), json!([""]), too_many] {
        let response = open_with(&fx, refused).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(body_json(response).await["error"], "connector_not_allowed");
    }
    // A configured source the team has no layer on is as unavailable as an unknown one.
    let response = open_with(&fx, json!([format!("o{}", fx.source)])).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(case_count(&fx).await, 0);
    let queued: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM job WHERE kind = 'detective.run' AND payload->>'run_id' IN \
         (SELECT run.id::text FROM run JOIN \"case\" ON \"case\".id = run.case_id \
          WHERE team_id = $1)",
    )
    .bind(fx.team)
    .fetch_one(&fx.state.pool)
    .await
    .expect("job count");
    assert_eq!(queued, 0);
}

#[tokio::test]
async fn opening_without_connectors_sends_no_tools() {
    let fx = connectors().await;
    let body = json!({ "team_id": fx.team, "question": "why?" });
    let response = request(
        fx.state.clone(),
        post_json("/api/cases", &fx.operator, true, &body),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let run_id: Uuid = sqlx::query_scalar(
        "SELECT run.id FROM run JOIN \"case\" ON \"case\".id = run.case_id WHERE team_id = $1",
    )
    .bind(fx.team)
    .fetch_one(&fx.state.pool)
    .await
    .expect("run id");

    run::execute(&fx.state.precinct(), run_id)
        .await
        .expect("execute");

    let sent = fx.llm.lock().expect("requests lock").clone();
    assert!(!sent.is_empty());
    for request in &sent {
        assert!(
            request["tools"]
                .as_array()
                .is_none_or(|tools| tools.is_empty())
        );
    }
    assert_eq!(fx.mcp_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn duplicate_connectors_are_deduplicated() {
    let fx = connectors().await;
    let response = open_with(&fx, json!([fx.source, fx.source])).await;
    assert_eq!(response.status(), StatusCode::OK);
    let payload: Value = sqlx::query_scalar(
        "SELECT step.payload FROM run_step step JOIN run ON run.id = step.run_id \
         JOIN \"case\" ON \"case\".id = run.case_id WHERE team_id = $1 AND seq = 0",
    )
    .bind(fx.team)
    .fetch_one(&fx.state.pool)
    .await
    .expect("question step");
    assert_eq!(payload["connectors"], json!([fx.source]));
}

/// These tests run turns by calling `run::execute` themselves. A job left queued would be
/// claimed by `worker_completes_a_job_and_gives_up_on_the_fourth_claim`, which drains the
/// global queue, and eat its claim budget.
async fn drop_queued_jobs(fx: &Connectors) {
    sqlx::query(
        "DELETE FROM job WHERE kind = 'detective.run' AND status = 'queued' \
         AND payload->>'run_id' IN (SELECT run.id::text FROM run \
         JOIN \"case\" ON \"case\".id = run.case_id WHERE team_id = $1)",
    )
    .bind(fx.team)
    .execute(&fx.state.pool)
    .await
    .expect("drop queued jobs");
}

async fn follow_up(fx: &Connectors, case: Uuid, connectors: Value) -> axum::response::Response {
    let response = follow_up_as(fx, &fx.operator, case, connectors).await;
    drop_queued_jobs(fx).await;
    response
}

async fn follow_up_as(
    fx: &Connectors,
    who: &Session,
    case: Uuid,
    connectors: Value,
) -> axum::response::Response {
    let body = json!({ "question": "and the errors?", "connectors": connectors });
    request(
        fx.state.clone(),
        post_json(&format!("/api/cases/{case}/runs"), who, true, &body),
    )
    .await
}

/// Open a case on the fixture's team and return its id and first run id.
async fn open_first_turn(fx: &Connectors, connectors: Value) -> (Uuid, Uuid) {
    let response = open_with(fx, connectors).await;
    assert_eq!(response.status(), StatusCode::OK);
    drop_queued_jobs(fx).await;
    let case: Uuid = body_json(response).await["id"]
        .as_str()
        .expect("case id")
        .parse()
        .expect("uuid");
    let run: Uuid = sqlx::query_scalar("SELECT id FROM run WHERE case_id = $1")
        .bind(case)
        .fetch_one(&fx.state.pool)
        .await
        .expect("run id");
    (case, run)
}

async fn detail_of(fx: &Connectors, case: Uuid) -> Value {
    body_json(
        request(
            fx.state.clone(),
            get_with_cookie(&format!("/api/cases/{case}"), &fx.operator.cookie),
        )
        .await,
    )
    .await
}

#[tokio::test]
async fn follow_up_runs_a_second_turn() {
    let fx = connectors().await;
    let (case, first) = open_first_turn(&fx, json!([fx.source])).await;
    run::execute(&fx.state.precinct(), first)
        .await
        .expect("first turn");

    let response = follow_up(&fx, case, json!([fx.source])).await;
    assert_eq!(response.status(), StatusCode::OK);
    let second: Uuid = body_json(response).await["run_id"]
        .as_str()
        .expect("run id")
        .parse()
        .expect("uuid");
    run::execute(&fx.state.precinct(), second)
        .await
        .expect("second turn");

    let detail = detail_of(&fx, case).await;
    let runs = detail["runs"].as_array().expect("runs");
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0]["id"], first.to_string());
    assert_eq!(runs[1]["id"], second.to_string());
    assert_eq!(runs[1]["steps"][0]["text"], "and the errors?");
    assert_eq!(runs[1]["steps"][0]["connectors"], json!([fx.source]));

    let sent = fx.llm.lock().expect("requests lock").clone();
    let last = sent.last().expect("a request").to_string();
    assert!(
        last.contains("why?") && last.contains("nothing found"),
        "{last}"
    );

    // Cancel targets the latest run: a third turn is queued, cancelling it leaves the others.
    let third = follow_up(&fx, case, json!([])).await;
    assert_eq!(third.status(), StatusCode::OK);
    let cancel = post_with_cookie(
        &format!("/api/cases/{case}/cancel"),
        &fx.operator.cookie,
        Some(&fx.operator.csrf),
    );
    assert!(
        request(fx.state.clone(), cancel)
            .await
            .status()
            .is_success()
    );
    let statuses: Vec<String> = detail_of(&fx, case).await["runs"]
        .as_array()
        .expect("runs")
        .iter()
        .map(|r| r["status"].as_str().expect("status").to_string())
        .collect();
    assert_eq!(statuses[0], "succeeded");
    assert_eq!(statuses[1], "succeeded");
    assert_ne!(statuses[2], "succeeded");
}

#[tokio::test]
async fn follow_up_while_a_turn_runs_is_refused() {
    let fx = connectors().await;
    let (case, _) = open_first_turn(&fx, json!([])).await;
    let response = follow_up(&fx, case, json!([])).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(body_json(response).await["error"], "run_in_progress");
    let mut conn = fx.state.pool.acquire().await.expect("connection");
    assert_eq!(
        cases::runs_for_case(&mut conn, case)
            .await
            .expect("runs")
            .len(),
        1
    );
}

#[tokio::test]
async fn follow_up_on_another_teams_case_is_forbidden() {
    let fx = connectors().await;
    let (case, first) = open_first_turn(&fx, json!([])).await;
    finish(&fx.state, first).await;
    let other_team = team(&fx.state).await;
    let outsider = member(&fx.state, other_team, TeamRole::Operator).await;

    let response = follow_up_as(&fx, &outsider, case, json!([])).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let denied: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_event WHERE actor = $1 AND outcome = 'denied'",
    )
    .bind(&outsider.subject)
    .fetch_one(&fx.state.pool)
    .await
    .expect("denied count");
    assert_eq!(denied, 1);
    let mut conn = fx.state.pool.acquire().await.expect("connection");
    assert_eq!(
        cases::runs_for_case(&mut conn, case)
            .await
            .expect("runs")
            .len(),
        1
    );
}

#[tokio::test]
async fn follow_up_with_a_connector_the_team_lost() {
    let fx = connectors().await;
    let (case, first) = open_first_turn(&fx, json!([fx.source])).await;
    run::execute(&fx.state.precinct(), first)
        .await
        .expect("first turn");
    let mut conn = fx.state.pool.acquire().await.expect("connection");
    tool_policy::delete_layer(&mut conn, fx.team, &fx.source)
        .await
        .expect("remove layer");
    drop(conn);

    let response = follow_up(&fx, case, json!([fx.source])).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body_json(response).await["error"], "connector_not_allowed");
    let mut conn = fx.state.pool.acquire().await.expect("connection");
    assert_eq!(
        cases::runs_for_case(&mut conn, case)
            .await
            .expect("runs")
            .len(),
        1
    );
}

#[tokio::test]
async fn events_for_a_run_of_another_case_is_not_found() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let owner = member(&state, team, TeamRole::Operator).await;
    let (case_a, run_a, _) = seed(&state, team, &owner).await;
    let (_, run_b, _) = seed(&state, team, &owner).await;
    finish(&state, run_a).await;

    let get = |run: Uuid| {
        get_with_cookie(
            &format!("/api/cases/{case_a}/events?run={run}"),
            &owner.cookie,
        )
    };
    let response = request(state.clone(), get(run_b)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = request(state, get(run_a)).await;
    assert_eq!(response.status(), StatusCode::OK);
}

// ---- human investigation actions ----

async fn act(
    state: &AppState,
    who: &Session,
    method: &str,
    path: &str,
    body: Value,
) -> (StatusCode, Value) {
    let call = Request::builder()
        .method(method)
        .uri(path)
        .header("cookie", &who.cookie)
        .header("x-csrf-token", &who.csrf)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("build request");
    let response = request(state.clone(), call).await;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn add_lead(state: &AppState, who: &Session, case: Uuid, title: &str) -> (StatusCode, Value) {
    act(
        state,
        who,
        "POST",
        &format!("/api/cases/{case}/leads"),
        json!({ "title": title }),
    )
    .await
}

async fn set_status(
    state: &AppState,
    who: &Session,
    case: Uuid,
    body: Value,
) -> (StatusCode, Value) {
    act(
        state,
        who,
        "PUT",
        &format!("/api/cases/{case}/status"),
        body,
    )
    .await
}

async fn detail_as(state: &AppState, who: &Session, case: Uuid) -> Value {
    body_json(
        request(
            state.clone(),
            get_with_cookie(&format!("/api/cases/{case}"), &who.cookie),
        )
        .await,
    )
    .await
}

fn lead_id(created: &Value) -> i64 {
    created["id"].as_i64().expect("lead id")
}

#[tokio::test]
async fn viewer_gets_403_on_each_action() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let operator = member(&state, team, TeamRole::Operator).await;
    let viewer = member(&state, team, TeamRole::Viewer).await;
    let (case, _, evidence) = seed(&state, team, &operator).await;
    let lead = lead_id(&add_lead(&state, &operator, case, "cache").await.1);
    let base = format!("/api/cases/{case}");
    let calls = [
        ("POST", format!("{base}/leads"), json!({ "title": "x" })),
        (
            "POST",
            format!("{base}/leads/{lead}/dismiss"),
            json!({ "reason": "x" }),
        ),
        (
            "POST",
            format!("{base}/evidence/{evidence}/reject"),
            json!({ "reason": "x" }),
        ),
        (
            "POST",
            format!("{base}/evidence/{evidence}/restore"),
            json!({}),
        ),
        ("PUT", format!("{base}/status"), json!({ "status": "cold" })),
    ];
    for (method, path, body) in calls {
        let (status, _) = act(&state, &viewer, method, &path, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM audit_event WHERE actor = $1 AND outcome = 'denied'"
        )
        .bind(&viewer.subject)
        .fetch_one(&state.pool)
        .await
        .expect("count"),
        5
    );
}

#[tokio::test]
async fn non_author_operator_cannot_close() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let author = member(&state, team, TeamRole::Operator).await;
    let other = member(&state, team, TeamRole::Operator).await;
    let (case, _, _) = seed(&state, team, &author).await;
    let (status, _) = set_status(&state, &other, case, json!({ "status": "cold" })).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        detail_as(&state, &other, case).await["case"]["status"],
        "open"
    );
    let rights = &detail_as(&state, &other, case).await["rights"];
    assert_eq!(rights["act"], true);
    assert_eq!(rights["close"], false);
}

#[tokio::test]
async fn author_and_team_admin_can_close() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let author = member(&state, team, TeamRole::Operator).await;
    let admin = member(&state, team, TeamRole::TeamAdmin).await;
    let (first, _, _) = seed(&state, team, &author).await;
    let (second, _, _) = seed(&state, team, &author).await;
    let cold = json!({ "status": "cold" });
    assert_eq!(
        set_status(&state, &author, first, cold.clone()).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        set_status(&state, &admin, second, cold).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        audit_count(&state, &admin.subject, "case.status_changed").await,
        1
    );
}

#[tokio::test]
async fn reject_then_restore_moves_level() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let operator = member(&state, team, TeamRole::Operator).await;
    let (case, _, evidence) = seed(&state, team, &operator).await;
    let lead = lead_id(&add_lead(&state, &operator, case, "cache").await.1);
    let mut conn = state.pool.acquire().await.expect("connection");
    basile_store::leads::link(
        &mut conn,
        lead,
        evidence,
        basile_domain::investigation::Stance::For,
        basile_domain::investigation::Strength::Strong,
    )
    .await
    .expect("link");
    drop(conn);
    let level = |d: &Value| d["leads"][0]["level"].as_str().expect("level").to_string();
    assert_eq!(level(&detail_as(&state, &operator, case).await), "medium");

    let path = format!("/api/cases/{case}/evidence/{evidence}");
    let (status, _) = act(
        &state,
        &operator,
        "POST",
        &format!("{path}/reject"),
        json!({ "reason": "stale cache" }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let rejected = detail_as(&state, &operator, case).await;
    assert_eq!(level(&rejected), "hypothesis");
    assert_eq!(rejected["evidence"][0]["admission"], "rejected");

    let (status, _) = act(
        &state,
        &operator,
        "POST",
        &format!("{path}/restore"),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let restored = detail_as(&state, &operator, case).await;
    assert_eq!(level(&restored), "medium");
    assert_eq!(restored["evidence"][0]["admission"], "admitted");
    assert_eq!(restored["leads"][0]["links"][0]["stance"], "for");
}

#[tokio::test]
async fn close_then_reopen() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let operator = member(&state, team, TeamRole::Operator).await;
    let (case, _, _) = seed(&state, team, &operator).await;
    let lead = lead_id(&add_lead(&state, &operator, case, "cache").await.1);

    let (status, _) = set_status(
        &state,
        &operator,
        case,
        json!({ "status": "solved", "retained_lead": lead }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let closed = detail_as(&state, &operator, case).await;
    assert_eq!(closed["case"]["status"], "solved");
    assert_eq!(closed["case"]["retained_lead_id"], lead);
    assert!(closed["case"]["closed_at"].is_string());

    let (status, _) = set_status(&state, &operator, case, json!({ "status": "open" })).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let reopened = detail_as(&state, &operator, case).await;
    assert_eq!(reopened["case"]["status"], "open");
    assert!(reopened["case"]["retained_lead_id"].is_null());
    assert!(reopened["case"]["closed_at"].is_null());
    assert_eq!(
        add_lead(&state, &operator, case, "dns").await.0,
        StatusCode::OK
    );

    let (status, body) = set_status(&state, &operator, case, json!({ "status": "open" })).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "invalid_transition");
}

#[tokio::test]
async fn close_cancels_running_run() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let operator = member(&state, team, TeamRole::Operator).await;
    let (case, run, _) = seed(&state, team, &operator).await;
    let (status, _) = set_status(&state, &operator, case, json!({ "status": "unsolved" })).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let cancelled: bool = sqlx::query_scalar("SELECT cancel_requested FROM run WHERE id = $1")
        .bind(run)
        .fetch_one(&state.pool)
        .await
        .expect("run");
    assert!(cancelled);
}

#[tokio::test]
async fn closed_case_rejects_actions() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let operator = member(&state, team, TeamRole::Operator).await;
    let (case, run, evidence) = seed(&state, team, &operator).await;
    finish(&state, run).await;
    let lead = lead_id(&add_lead(&state, &operator, case, "cache").await.1);
    set_status(&state, &operator, case, json!({ "status": "cold" })).await;

    let base = format!("/api/cases/{case}");
    let calls = [
        ("POST", format!("{base}/leads"), json!({ "title": "x" })),
        (
            "POST",
            format!("{base}/leads/{lead}/dismiss"),
            json!({ "reason": "x" }),
        ),
        (
            "POST",
            format!("{base}/evidence/{evidence}/reject"),
            json!({ "reason": "x" }),
        ),
        (
            "POST",
            format!("{base}/evidence/{evidence}/restore"),
            json!({}),
        ),
    ];
    for (method, path, body) in calls {
        let (status, body) = act(&state, &operator, method, &path, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{path}");
        assert_eq!(body["error"], "case_closed", "{path}");
    }
}

#[tokio::test]
async fn lead_in_other_case_is_404() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let operator = member(&state, team, TeamRole::Operator).await;
    let (a, _, _) = seed(&state, team, &operator).await;
    let (b, _, b_evidence) = seed(&state, team, &operator).await;
    let b_lead = lead_id(&add_lead(&state, &operator, b, "cache").await.1);
    let (status, _) = act(
        &state,
        &operator,
        "POST",
        &format!("/api/cases/{a}/leads/{b_lead}/dismiss"),
        json!({ "reason": "x" }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = act(
        &state,
        &operator,
        "POST",
        &format!("/api/cases/{a}/evidence/{b_evidence}/reject"),
        json!({ "reason": "x" }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = set_status(
        &state,
        &operator,
        a,
        json!({ "status": "solved", "retained_lead": b_lead }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn human_lead_limit_409() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let operator = member(&state, team, TeamRole::Operator).await;
    let (case, _, _) = seed(&state, team, &operator).await;
    for n in 0..20 {
        assert_eq!(
            add_lead(&state, &operator, case, &format!("lead {n}"))
                .await
                .0,
            StatusCode::OK
        );
    }
    let (status, body) = add_lead(&state, &operator, case, "one too many").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "lead_limit");
}

#[tokio::test]
async fn solved_needs_retained_lead() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let operator = member(&state, team, TeamRole::Operator).await;
    let (case, _, _) = seed(&state, team, &operator).await;
    let lead = lead_id(&add_lead(&state, &operator, case, "cache").await.1);
    let dismissed = lead_id(&add_lead(&state, &operator, case, "dns").await.1);
    act(
        &state,
        &operator,
        "POST",
        &format!("/api/cases/{case}/leads/{dismissed}/dismiss"),
        json!({ "reason": "no" }),
    )
    .await;
    for body in [
        json!({ "status": "solved" }),
        json!({ "status": "solved", "retained_lead": dismissed }),
        json!({ "status": "solved", "retained_lead": 999_999_999 }),
        json!({ "status": "bogus" }),
    ] {
        let (status, error) = set_status(&state, &operator, case, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(error["error"], "invalid_input");
    }
    let (status, _) = set_status(&state, &operator, case, json!({ "status": "unsolved" })).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    set_status(&state, &operator, case, json!({ "status": "open" })).await;
    let (status, _) = set_status(
        &state,
        &operator,
        case,
        json!({ "status": "solved", "retained_lead": lead }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn dismissing_twice_and_bad_fields() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let operator = member(&state, team, TeamRole::Operator).await;
    let (case, _, _) = seed(&state, team, &operator).await;
    let lead = lead_id(&add_lead(&state, &operator, case, "cache").await.1);
    let dismiss = format!("/api/cases/{case}/leads/{lead}/dismiss");
    let (status, _) = act(
        &state,
        &operator,
        "POST",
        &dismiss,
        json!({ "reason": "no" }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = act(
        &state,
        &operator,
        "POST",
        &dismiss,
        json!({ "reason": "no" }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "invalid_transition");
    for title in ["", "two\nlines", "a\u{2028}b"] {
        let (status, body) = add_lead(&state, &operator, case, title).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{title:?}");
        assert_eq!(body["error"], "invalid_input");
    }
}

#[tokio::test]
async fn token_in_title_is_redacted() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let operator = member(&state, team, TeamRole::Operator).await;
    let (case, _, _) = seed(&state, team, &operator).await;
    let token = format!("{}{}", "ghp_", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8");
    let (status, _) = add_lead(&state, &operator, case, &format!("leaked {token}")).await;
    assert_eq!(status, StatusCode::OK);
    let title: String = sqlx::query_scalar("SELECT title FROM lead WHERE case_id = $1")
        .bind(case)
        .fetch_one(&state.pool)
        .await
        .expect("title");
    assert!(!title.contains(&token), "{title}");
    assert!(title.contains("redacted"), "{title}");
}

#[tokio::test]
async fn audit_has_ids_only() {
    let state = state_llm(true).await;
    let team = team(&state).await;
    let operator = member(&state, team, TeamRole::Operator).await;
    let (case, _, evidence) = seed(&state, team, &operator).await;
    let lead = lead_id(&add_lead(&state, &operator, case, "TITLE-MARKER").await.1);
    let base = format!("/api/cases/{case}");
    act(
        &state,
        &operator,
        "POST",
        &format!("{base}/leads/{lead}/dismiss"),
        json!({ "reason": "REASON-MARKER" }),
    )
    .await;
    act(
        &state,
        &operator,
        "POST",
        &format!("{base}/evidence/{evidence}/reject"),
        json!({ "reason": "REASON-MARKER" }),
    )
    .await;
    act(
        &state,
        &operator,
        "POST",
        &format!("{base}/evidence/{evidence}/restore"),
        json!({}),
    )
    .await;
    set_status(&state, &operator, case, json!({ "status": "cold" })).await;
    for action in [
        "lead.added",
        "lead.dismissed",
        "evidence.rejected",
        "evidence.restored",
        "case.status_changed",
    ] {
        assert_eq!(
            audit_count(&state, &operator.subject, action).await,
            1,
            "{action}"
        );
    }
    let details: Vec<String> = sqlx::query_scalar(
        "SELECT details::text FROM audit_event WHERE actor = $1 AND action LIKE ANY \
         (ARRAY['lead.%', 'evidence.%', 'case.status_changed'])",
    )
    .bind(&operator.subject)
    .fetch_all(&state.pool)
    .await
    .expect("details");
    assert_eq!(details.len(), 5);
    for text in details {
        assert!(!text.contains("MARKER"), "{text}");
    }
}

mod common;

use alert_sleuth_domain::TeamRole;
use alert_sleuth_server::tools::{ExternalTool, Registry};
use alert_sleuth_store::audit;
use axum::Router;
use axum::http::StatusCode;
use axum::http::header::HeaderValue;
use common::*;
use std::time::Duration;

#[tokio::test]
async fn tools_hides_cards_above_role() {
    let registry = Registry::new(vec![
        ExternalTool {
            id: "viewer-tool".to_string(),
            name: "Viewer Tool".to_string(),
            description: String::new(),
            url: "https://viewer.example.com".to_string(),
            health_url: None,
            required_role: TeamRole::Viewer,
        },
        ExternalTool {
            id: "admin-tool".to_string(),
            name: "Admin Tool".to_string(),
            description: String::new(),
            url: "https://admin.example.com".to_string(),
            health_url: None,
            required_role: TeamRole::TeamAdmin,
        },
    ])
    .expect("create registry");

    let state = state_with_tools(registry, None).await;

    let (_, viewer_cookie, _) = login(&state, &["viewer"], chrono::Duration::hours(1)).await;
    let response = request(state.clone(), get_with_cookie("/api/tools", &viewer_cookie)).await;
    assert_eq!(response.status(), StatusCode::OK);

    let value = body_json(response).await;
    let tools = value["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["id"], "viewer-tool");
    assert_eq!(tools[0]["health"], "unknown");

    let (_, admin_cookie, _) = login(&state, &["admin"], chrono::Duration::hours(1)).await;
    let response = request(state.clone(), get_with_cookie("/api/tools", &admin_cookie)).await;
    assert_eq!(response.status(), StatusCode::OK);

    let value = body_json(response).await;
    let tools = value["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 2);

    let ids: Vec<&str> = tools
        .iter()
        .map(|tool| tool["id"].as_str().expect("tool id"))
        .collect();
    assert!(ids.contains(&"viewer-tool"));
    assert!(ids.contains(&"admin-tool"));
}

#[tokio::test]
async fn tools_unreachable_is_down_not_error() {
    let registry = Registry::new(vec![ExternalTool {
        id: "unreachable".to_string(),
        name: "Unreachable".to_string(),
        description: String::new(),
        url: "https://unreachable.example.com".to_string(),
        health_url: Some("http://127.0.0.1:9/health".to_string()),
        required_role: TeamRole::Viewer,
    }])
    .expect("create registry");

    let state = state_with_tools(registry, None).await;
    let (_, cookie, _) = login(&state, &["viewer"], chrono::Duration::hours(1)).await;

    let response = request(state, get_with_cookie("/api/tools", &cookie)).await;
    assert_eq!(response.status(), StatusCode::OK);

    let value = body_json(response).await;
    assert_eq!(value["tools"][0]["health"], "down");
}

#[tokio::test]
async fn tools_reachable_is_up() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind listener");
    let addr = listener.local_addr().expect("listener address");

    tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route("/health", axum::routing::get(|| async { "ok" })),
        )
        .await
        .expect("serve health endpoint");
    });

    tokio::time::sleep(Duration::from_millis(10)).await;

    let registry = Registry::new(vec![ExternalTool {
        id: "reachable".to_string(),
        name: "Reachable".to_string(),
        description: String::new(),
        url: "https://reachable.example.com".to_string(),
        health_url: Some(format!("http://{addr}/health")),
        required_role: TeamRole::Viewer,
    }])
    .expect("create registry");

    let state = state_with_tools(registry, None).await;
    let (_, cookie, _) = login(&state, &["viewer"], chrono::Duration::hours(1)).await;

    let response = request(state, get_with_cookie("/api/tools", &cookie)).await;
    assert_eq!(response.status(), StatusCode::OK);

    let value = body_json(response).await;
    assert_eq!(value["tools"][0]["health"], "up");
    assert!(value["tools"][0]["latency_ms"].is_number());
}

#[tokio::test]
async fn audit_requires_admin() {
    let state = state().await;

    let (_, operator_cookie, _) = login(&state, &["operator"], chrono::Duration::hours(1)).await;
    let response = request(
        state.clone(),
        get_with_cookie("/api/audit", &operator_cookie),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = request(state, get("/api/audit")).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn audit_lists_and_filters_for_admin() {
    let state = state().await;
    let (_, admin_cookie, _) = login(&state, &["admin"], chrono::Duration::hours(1)).await;

    let actor = format!("audit-test-{}", uuid::Uuid::new_v4());
    let mut conn = state.pool.acquire().await.expect("acquire connection");

    audit::record(
        &mut conn,
        audit::NewAuditEvent {
            actor: &actor,
            actor_name: "Test User",
            action: audit::AuditAction::AuthLogin,
            target: "target",
            outcome: audit::Outcome::Ok,
            details: serde_json::json!({}),
        },
    )
    .await
    .expect("record first event");

    audit::record(
        &mut conn,
        audit::NewAuditEvent {
            actor: &actor,
            actor_name: "Test User",
            action: audit::AuditAction::AuthLogout,
            target: "target",
            outcome: audit::Outcome::Ok,
            details: serde_json::json!({}),
        },
    )
    .await
    .expect("record second event");

    let response = request(
        state.clone(),
        get_with_cookie(&format!("/api/audit?actor={actor}"), &admin_cookie),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let value = body_json(response).await;
    let events = value["events"].as_array().expect("events array");
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["action"], "auth.logout");
    assert_eq!(events[1]["action"], "auth.login");

    let response = request(
        state.clone(),
        get_with_cookie(
            &format!("/api/audit?actor={actor}&action=auth.login"),
            &admin_cookie,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let value = body_json(response).await;
    let events = value["events"].as_array().expect("events array");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["action"], "auth.login");

    let response = request(
        state.clone(),
        get_with_cookie(&format!("/api/audit?actor={actor}&limit=1"), &admin_cookie),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let value = body_json(response).await;
    let events = value["events"].as_array().expect("events array");
    assert_eq!(events.len(), 1);

    let first_id = value["events"][0]["id"].as_i64().expect("event id");
    assert_eq!(value["next_before_id"].as_i64(), Some(first_id));

    let response = request(
        state,
        get_with_cookie(
            &format!("/api/audit?actor={actor}&limit=1&before_id={first_id}"),
            &admin_cookie,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let value = body_json(response).await;
    let events = value["events"].as_array().expect("events array");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["action"], "auth.login");
}

#[tokio::test]
async fn security_headers_present() {
    let state = state().await;

    let response = request(state, get("/healthz")).await;
    assert_eq!(response.status(), StatusCode::OK);

    assert_eq!(
        response.headers().get("x-content-type-options"),
        Some(&HeaderValue::from_static("nosniff"))
    );
    assert!(response.headers().get("content-security-policy").is_some());
}

#[tokio::test]
async fn unknown_api_path_is_404_even_with_web_dir() {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&dir).expect("create temp web dir");
    std::fs::write(dir.join("index.html"), "spa").expect("write index.html");

    let registry = Registry::new(Vec::new()).expect("empty registry");
    let state = state_with_tools(registry, Some(dir.to_string_lossy().into_owned())).await;

    let response = request(state.clone(), get("/audit")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_text(response).await, "spa");

    let response = request(state, get("/api/nope")).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn viewer_denied_audit_is_recorded() {
    let state = state().await;
    let (subject, cookie, _) = login(&state, &["viewer"], chrono::Duration::hours(1)).await;

    let response = request(state.clone(), get_with_cookie("/api/audit", &cookie)).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let mut conn = state.pool.acquire().await.expect("acquire connection");
    let events = audit::list(
        &mut conn,
        &audit::AuditFilter {
            actor: Some(&subject),
            action: Some("access.denied"),
            before_id: None,
            limit: 10,
        },
    )
    .await
    .expect("list audit");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].target.0, "view_audit");
    assert_eq!(events[0].outcome.to_string(), "denied");
}

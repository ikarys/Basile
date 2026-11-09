use alert_sleuth_domain::Role;
use alert_sleuth_domain::RoleMapping;
use alert_sleuth_server::config::Config;
use alert_sleuth_server::tools::{ExternalTool, Registry};
use alert_sleuth_server::{AppState, app};
use alert_sleuth_store::{audit, sessions, users};
use axum::Router;
use axum::body::Body;
use axum::http::header::HeaderValue;
use axum::http::{Request, StatusCode};
use axum::response::Response;

use http_body_util::BodyExt;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

async fn state_with(tools: Registry, web_dir: Option<String>) -> AppState {
    let database_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must point to a migrated database (just test)");
    let pool = alert_sleuth_store::connect(&database_url)
        .await
        .expect("connect to test database");

    let config = Config {
        database_url,
        bind_addr: "127.0.0.1:0".to_string(),
        public_url: "http://localhost".to_string(),
        session_ttl: chrono::Duration::hours(1),
        cookie_secure: false,
        oidc: None,
        role_mapping: RoleMapping::default(),
        tools_file: None,
        web_dir,
        llm: None,
        mcp_file: None,
    };

    AppState {
        pool,
        config: Arc::new(config),
        oidc: None,
        tools: Arc::new(tools),
        llm: None,
        mcp: Arc::new(Vec::new()),
    }
}

async fn state(tools: Registry) -> AppState {
    state_with(tools, None).await
}

async fn login(state: &AppState, roles: &[&str], ttl: chrono::Duration) -> (String, String) {
    let subject = format!("test-{}", uuid::Uuid::new_v4());
    let mut conn = state.pool.acquire().await.expect("acquire connection");
    let user = users::upsert_on_login(
        &mut conn,
        &subject,
        Some(&format!("{subject}@example.com")),
        "Test User",
    )
    .await
    .expect("upsert user");

    let role_strings: Vec<String> = roles.iter().map(|role| role.to_string()).collect();
    let (token, session) = sessions::create(&mut conn, user.id.0, &role_strings, ttl)
        .await
        .expect("create session");

    (
        format!("as_session={token}"),
        session.csrf_token.to_string(),
    )
}

async fn request(state: AppState, request: Request<Body>) -> Response {
    app(state).oneshot(request).await.expect("serve request")
}

fn get(path: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .body(Body::empty())
        .expect("build request")
}

fn get_with_cookie(path: &str, cookie: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .header("cookie", cookie)
        .body(Body::empty())
        .expect("build request")
}

#[allow(dead_code)]
fn post_with_cookie(path: &str, cookie: &str, csrf: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder()
        .method("POST")
        .uri(path)
        .header("cookie", cookie);

    if let Some(csrf) = csrf {
        builder = builder.header("x-csrf-token", csrf);
    }

    builder.body(Body::empty()).expect("build request")
}

async fn body_text(response: Response) -> String {
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    String::from_utf8(bytes.to_vec()).expect("body is utf8")
}

#[tokio::test]
async fn tools_hides_cards_above_role() {
    let registry = Registry::new(vec![
        ExternalTool {
            id: "viewer-tool".to_string(),
            name: "Viewer Tool".to_string(),
            description: String::new(),
            url: "https://viewer.example.com".to_string(),
            health_url: None,
            required_role: Role::Viewer,
        },
        ExternalTool {
            id: "admin-tool".to_string(),
            name: "Admin Tool".to_string(),
            description: String::new(),
            url: "https://admin.example.com".to_string(),
            health_url: None,
            required_role: Role::Admin,
        },
    ])
    .expect("create registry");

    let state = state(registry).await;

    let (viewer_token, _) = login(&state, &["viewer"], chrono::Duration::hours(1)).await;
    let response = request(state.clone(), get_with_cookie("/api/tools", &viewer_token)).await;
    assert_eq!(response.status(), StatusCode::OK);

    let value: serde_json::Value =
        serde_json::from_str(&body_text(response).await).expect("json body");
    let tools = value["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["id"], "viewer-tool");
    assert_eq!(tools[0]["health"], "unknown");

    let (admin_token, _) = login(&state, &["admin"], chrono::Duration::hours(1)).await;
    let response = request(state.clone(), get_with_cookie("/api/tools", &admin_token)).await;
    assert_eq!(response.status(), StatusCode::OK);

    let value: serde_json::Value =
        serde_json::from_str(&body_text(response).await).expect("json body");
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
        required_role: Role::Viewer,
    }])
    .expect("create registry");

    let state = state(registry).await;
    let (token, _) = login(&state, &["viewer"], chrono::Duration::hours(1)).await;

    let response = request(state, get_with_cookie("/api/tools", &token)).await;
    assert_eq!(response.status(), StatusCode::OK);

    let value: serde_json::Value =
        serde_json::from_str(&body_text(response).await).expect("json body");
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
        required_role: Role::Viewer,
    }])
    .expect("create registry");

    let state = state(registry).await;
    let (token, _) = login(&state, &["viewer"], chrono::Duration::hours(1)).await;

    let response = request(state, get_with_cookie("/api/tools", &token)).await;
    assert_eq!(response.status(), StatusCode::OK);

    let value: serde_json::Value =
        serde_json::from_str(&body_text(response).await).expect("json body");
    assert_eq!(value["tools"][0]["health"], "up");
    assert!(value["tools"][0]["latency_ms"].is_number());
}

#[tokio::test]
async fn audit_requires_admin() {
    let state = state(Registry::new(Vec::new()).expect("empty registry")).await;

    let (operator_token, _) = login(&state, &["operator"], chrono::Duration::hours(1)).await;
    let response = request(
        state.clone(),
        get_with_cookie("/api/audit", &operator_token),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = request(state, get("/api/audit")).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn audit_lists_and_filters_for_admin() {
    let state = state(Registry::new(Vec::new()).expect("empty registry")).await;
    let (admin_token, _) = login(&state, &["admin"], chrono::Duration::hours(1)).await;

    let actor = format!("audit-test-{}", uuid::Uuid::new_v4());
    let mut conn = state.pool.acquire().await.expect("acquire connection");

    audit::record(
        &mut conn,
        audit::NewAuditEvent {
            actor: &actor,
            actor_name: "Test User",
            action: "test.one",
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
            action: "test.two",
            target: "target",
            outcome: audit::Outcome::Ok,
            details: serde_json::json!({}),
        },
    )
    .await
    .expect("record second event");

    let response = request(
        state.clone(),
        get_with_cookie(&format!("/api/audit?actor={actor}"), &admin_token),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let value: serde_json::Value =
        serde_json::from_str(&body_text(response).await).expect("json body");
    let events = value["events"].as_array().expect("events array");
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["action"], "test.two");
    assert_eq!(events[1]["action"], "test.one");

    let response = request(
        state.clone(),
        get_with_cookie(
            &format!("/api/audit?actor={actor}&action=test.one"),
            &admin_token,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let value: serde_json::Value =
        serde_json::from_str(&body_text(response).await).expect("json body");
    let events = value["events"].as_array().expect("events array");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["action"], "test.one");

    let response = request(
        state.clone(),
        get_with_cookie(&format!("/api/audit?actor={actor}&limit=1"), &admin_token),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let value: serde_json::Value =
        serde_json::from_str(&body_text(response).await).expect("json body");
    let events = value["events"].as_array().expect("events array");
    assert_eq!(events.len(), 1);

    let first_id = value["events"][0]["id"].as_i64().expect("event id");
    assert_eq!(value["next_before_id"].as_i64(), Some(first_id));

    let response = request(
        state,
        get_with_cookie(
            &format!("/api/audit?actor={actor}&limit=1&before_id={first_id}"),
            &admin_token,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let value: serde_json::Value =
        serde_json::from_str(&body_text(response).await).expect("json body");
    let events = value["events"].as_array().expect("events array");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["action"], "test.one");
}

#[tokio::test]
async fn security_headers_present() {
    let state = state(Registry::new(Vec::new()).expect("empty registry")).await;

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
    let state = state_with(registry, Some(dir.to_string_lossy().into_owned())).await;

    let response = request(state.clone(), get("/audit")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_text(response).await, "spa");

    let response = request(state, get("/api/nope")).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

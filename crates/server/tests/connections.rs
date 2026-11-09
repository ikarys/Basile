use alert_sleuth_connectors::llm::{Llm, LlmConfig};
use alert_sleuth_connectors::mcp::McpServer;
use alert_sleuth_domain::RoleMapping;
use alert_sleuth_server::config::Config;
use alert_sleuth_server::tools::Registry;
use alert_sleuth_server::{AppState, app};
use alert_sleuth_store::{sessions, users};
use axum::http::{Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use http_body_util::BodyExt;
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;

async fn state(llm: Option<LlmConfig>, mcp: Vec<McpServer>) -> AppState {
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
        web_dir: None,
        llm: llm.clone(),
        mcp_file: None,
    };

    AppState {
        pool,
        config: Arc::new(config),
        oidc: None,
        tools: Arc::new(Registry::new(Vec::new()).expect("empty registry")),
        llm: llm.map(|llm_config| Arc::new(Llm::new(llm_config))),
        mcp: Arc::new(mcp),
    }
}

async fn login(state: &AppState, roles: &[&str]) -> (String, String, String) {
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

    let (token, session) = sessions::create(
        &mut conn,
        user.id.0,
        &role_strings,
        chrono::Duration::hours(1),
    )
    .await
    .expect("create session");

    (
        subject,
        format!("as_session={token}"),
        session.csrf_token.to_string(),
    )
}

async fn request(
    state: &AppState,
    method: &str,
    path: &str,
    cookie: &str,
    csrf: Option<&str>,
) -> axum::response::Response {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(axum::http::header::COOKIE, cookie);

    if let Some(csrf) = csrf {
        builder = builder.header(
            axum::http::header::HeaderName::from_static("x-csrf-token"),
            csrf,
        );
    }

    let request = builder
        .body(axum::body::Body::empty())
        .expect("build request");

    app(state.clone())
        .oneshot(request)
        .await
        .expect("serve request")
}

async fn body_text(response: axum::response::Response) -> String {
    let collected = response.into_body().collect().await.expect("collect body");
    String::from_utf8(collected.to_bytes().to_vec()).expect("body is utf8")
}

async fn start_fake_llm() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake LLM listener");
    let addr = listener.local_addr().expect("fake LLM address");

    let router = axum::Router::new()
        .route("/v1/models", get(models_handler))
        .route("/v1/chat/completions", post(chat_handler));

    tokio::spawn(axum::serve(listener, router).into_future());

    format!("http://{addr}/v1")
}

async fn models_handler() -> axum::Json<Value> {
    axum::Json(serde_json::json!({
        "object": "list",
        "data": [
            {
                "id": "fake-model",
                "object": "model"
            }
        ]
    }))
}

async fn chat_handler() -> axum::response::Response {
    let first = serde_json::json!({
        "choices": [
            {
                "index": 0,
                "delta": {
                    "role": "assistant",
                    "content": "{\"status\":\"ok\"}"
                }
            }
        ]
    });

    let second = serde_json::json!({
        "choices": [
            {
                "index": 0,
                "delta": {},
                "finish_reason": "stop"
            }
        ]
    });

    let third = serde_json::json!({
        "choices": [],
        "usage": {
            "prompt_tokens": 11,
            "completion_tokens": 7
        }
    });

    let body = format!("data: {first}\n\ndata: {second}\n\ndata: {third}\n\ndata: [DONE]\n\n");

    (
        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
        body,
    )
        .into_response()
}

#[tokio::test]
async fn connections_requires_admin() {
    let state = state(None, Vec::new()).await;
    let (_, cookie, csrf) = login(&state, &["operator"]).await;

    let response = request(&state, "GET", "/api/connections", &cookie, Some(&csrf)).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = request(&state, "GET", "/api/usage", &cookie, Some(&csrf)).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn connections_reports_llm_up_and_dead_mcp_down() {
    let base_url = start_fake_llm().await;
    let llm = Some(LlmConfig {
        base_url,
        api_key: None,
        model: "fake-model".to_string(),
        max_tokens: 64,
    });

    let mcp = alert_sleuth_connectors::mcp::from_yaml(
        "servers:\n  - id: dead\n    name: Dead\n    url: http://127.0.0.1:9/mcp\n",
        |_| None,
    )
    .expect("parse MCP servers");

    let state = state(llm, mcp).await;
    let (_, cookie, csrf) = login(&state, &["admin"]).await;

    let response = request(&state, "GET", "/api/connections", &cookie, Some(&csrf)).await;
    assert_eq!(response.status(), StatusCode::OK);

    let value: Value = serde_json::from_str(&body_text(response).await).expect("JSON body");

    assert_eq!(value["llm"]["ok"], true);
    assert_eq!(value["llm"]["model_listed"], true);
    assert_eq!(value["mcp"][0]["ok"], false);

    let error = value["mcp"][0]["error"]
        .as_str()
        .expect("MCP error is a string");
    assert!(!error.is_empty());
}

#[tokio::test]
async fn connections_without_llm_reports_null() {
    let state = state(None, Vec::new()).await;
    let (_, cookie, csrf) = login(&state, &["admin"]).await;

    let response = request(&state, "GET", "/api/connections", &cookie, Some(&csrf)).await;
    assert_eq!(response.status(), StatusCode::OK);

    let value: Value = serde_json::from_str(&body_text(response).await).expect("JSON body");

    assert!(value["llm"].is_null());
    assert!(value["mcp"].as_array().is_some_and(|mcp| mcp.is_empty()));
}

#[tokio::test]
async fn llm_test_requires_csrf() {
    let state = state(None, Vec::new()).await;
    let (_, cookie, _) = login(&state, &["admin"]).await;

    let response = request(&state, "POST", "/api/connections/llm-test", &cookie, None).await;

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn llm_test_records_usage_and_audit() {
    let base_url = start_fake_llm().await;
    let llm = Some(LlmConfig {
        base_url,
        api_key: None,
        model: "fake-model".to_string(),
        max_tokens: 64,
    });

    let state = state(llm, Vec::new()).await;
    let (subject, cookie, csrf) = login(&state, &["admin"]).await;

    let response = request(
        &state,
        "POST",
        "/api/connections/llm-test",
        &cookie,
        Some(&csrf),
    )
    .await;

    assert_eq!(response.status(), StatusCode::OK);

    let value: Value = serde_json::from_str(&body_text(response).await).expect("JSON body");
    assert_eq!(value["ok"], true);
    assert_eq!(value["reply"]["status"], "ok");
    assert_eq!(value["prompt_tokens"], 11);

    let mut conn = state.pool.acquire().await.expect("acquire connection");

    let (prompt_tokens, completion_tokens): (i64, i64) = sqlx::query_as(
        "SELECT prompt_tokens, completion_tokens FROM usage_record WHERE actor = $1 AND tool = 'connections.llm-test'",
    )
    .bind(&subject)
    .fetch_one(&mut *conn)
    .await
    .expect("usage record");

    assert_eq!((prompt_tokens, completion_tokens), (11, 7));

    let audit_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_event WHERE actor = $1 AND action = 'llm.test' AND outcome = 'ok'",
    )
    .bind(&subject)
    .fetch_one(&mut *conn)
    .await
    .expect("audit count");

    assert_eq!(audit_count, 1);

    let response = request(&state, "GET", "/api/usage", &cookie, Some(&csrf)).await;
    assert_eq!(response.status(), StatusCode::OK);

    let value: Value = serde_json::from_str(&body_text(response).await).expect("JSON body");
    let totals = value["totals"].as_array().expect("usage totals array");

    assert!(totals.iter().any(|total| {
        total["actor"] == subject && total["calls"].as_i64().is_some_and(|calls| calls >= 1)
    }));
}

#[tokio::test]
async fn llm_test_without_llm_is_bad_request() {
    let state = state(None, Vec::new()).await;
    let (_, cookie, csrf) = login(&state, &["admin"]).await;

    let response = request(
        &state,
        "POST",
        "/api/connections/llm-test",
        &cookie,
        Some(&csrf),
    )
    .await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

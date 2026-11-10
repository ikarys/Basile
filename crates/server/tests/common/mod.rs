#![allow(dead_code)]
// Each test binary uses only a subset of these helpers.

use alert_sleuth_connectors::llm::{Llm, LlmConfig};
use alert_sleuth_connectors::mcp::McpServer;
use alert_sleuth_domain::{Access, Membership, TeamRole};
use alert_sleuth_server::config::{AuthSources, Config};
use alert_sleuth_server::tools::Registry;
use alert_sleuth_server::{AppState, app};
use alert_sleuth_store::{sessions, users};
use axum::body::Body;
use axum::http::{HeaderMap, Request};
use axum::response::Response;
use http_body_util::BodyExt;
use std::sync::Arc;
use tower::ServiceExt;

pub fn test_config(database_url: String) -> Config {
    Config {
        database_url,
        bind_addr: "127.0.0.1:0".to_string(),
        public_url: "http://localhost".to_string(),
        session_ttl: chrono::Duration::hours(1),
        cookie_secure: false,
        oidc: None,
        platform_admin_groups: Vec::new(),
        auth_sources: AuthSources {
            oidc: true,
            local: false,
        },
        client_ip_header: None,
        read_only_mode: false,
        tools_file: None,
        web_dir: None,
        llm: None,
        mcp_file: None,
    }
}

pub async fn state() -> AppState {
    state_with(|_config| {}, |_state| {}).await
}

pub async fn state_with(
    mutate_config: impl FnOnce(&mut Config),
    mutate_state: impl FnOnce(&mut AppState),
) -> AppState {
    let database_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must point to a migrated database (just test)");
    let pool = alert_sleuth_store::connect(&database_url)
        .await
        .expect("connect to test database");

    let mut config = test_config(database_url);
    mutate_config(&mut config);

    let mut state = AppState {
        pool,
        config: Arc::new(config),
        oidc: None,
        tools: Arc::new(Registry::new(Vec::new()).expect("empty registry")),
        llm: None,
        mcp: Arc::new(Vec::new()),
    };
    mutate_state(&mut state);

    state
}

pub async fn state_with_tools(tools: Registry, web_dir: Option<String>) -> AppState {
    state_with(
        |config| config.web_dir = web_dir,
        |state| state.tools = Arc::new(tools),
    )
    .await
}

pub async fn state_with_llm_mcp(llm: Option<LlmConfig>, mcp: Vec<McpServer>) -> AppState {
    let config_llm = llm.clone();
    state_with(
        |config| config.llm = config_llm,
        move |state| {
            state.llm = llm.map(|llm_config| Arc::new(Llm::new(llm_config)));
            state.mcp = Arc::new(mcp);
        },
    )
    .await
}

/// Session for a user holding `role` in a fresh team; "admin" means platform admin, "" means no access.
pub async fn login(
    state: &AppState,
    roles: &[&str],
    ttl: chrono::Duration,
) -> (String, String, String) {
    let access = Access {
        platform_admin: roles.contains(&"admin"),
        memberships: roles
            .iter()
            .filter_map(|role| TeamRole::parse(role))
            .map(|role| Membership {
                team_id: uuid::Uuid::new_v4(),
                role,
            })
            .collect(),
    };
    login_with(state, &access, ttl).await
}

/// Session carrying exactly `access`; returns (subject, cookie header, csrf token).
pub async fn login_with(
    state: &AppState,
    access: &Access,
    ttl: chrono::Duration,
) -> (String, String, String) {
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

    let (token, session) = sessions::create(&mut conn, user.id.0, access, ttl)
        .await
        .expect("create session");

    (
        subject,
        format!("as_session={token}"),
        session.csrf_token.to_string(),
    )
}

pub async fn request(state: AppState, request: Request<Body>) -> Response {
    app(state).oneshot(request).await.expect("serve request")
}

pub fn get(path: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .body(Body::empty())
        .expect("build request")
}

pub fn get_with_cookie(path: &str, cookie: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .header("cookie", cookie)
        .body(Body::empty())
        .expect("build request")
}

pub fn get_with_cookie_and_csrf(path: &str, cookie: &str, csrf: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .header("cookie", cookie)
        .header("x-csrf-token", csrf)
        .body(Body::empty())
        .expect("build request")
}

pub fn post_with_cookie(path: &str, cookie: &str, csrf: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder()
        .method("POST")
        .uri(path)
        .header("cookie", cookie);

    if let Some(csrf) = csrf {
        builder = builder.header("x-csrf-token", csrf);
    }

    builder.body(Body::empty()).expect("build request")
}

pub fn put_json(path: &str, cookie: &str, csrf: Option<&str>, body: &str) -> Request<Body> {
    let mut builder = Request::builder()
        .method("PUT")
        .uri(path)
        .header("cookie", cookie)
        .header("content-type", "application/json");

    if let Some(csrf) = csrf {
        builder = builder.header("x-csrf-token", csrf);
    }

    builder
        .body(Body::from(body.to_string()))
        .expect("build request")
}

pub async fn body_text(response: Response) -> String {
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    String::from_utf8(bytes.to_vec()).expect("body is utf8")
}

pub async fn body_json(response: Response) -> serde_json::Value {
    serde_json::from_str(&body_text(response).await).expect("json body")
}

pub fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all("set-cookie")
        .iter()
        .filter_map(|value| {
            let value = value.to_str().ok()?;
            let first = value.split(';').next()?;
            let (cookie_name, cookie_value) = first.split_once('=')?;
            (cookie_name.trim() == name).then(|| cookie_value.trim().to_string())
        })
        .next()
}

pub fn set_cookies(response: &Response) -> Vec<String> {
    response
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|value| value.to_str().expect("cookie is text").to_string())
        .collect()
}

pub fn has_cookie(cookies: &[String], name: &str) -> bool {
    cookies.iter().any(|cookie| {
        cookie
            .split(';')
            .next()
            .unwrap_or("")
            .split_once('=')
            .is_some_and(|(cookie_name, _)| cookie_name.trim() == name)
    })
}

pub fn cookie_named(cookies: &[String], name: &str) -> Option<String> {
    cookies.iter().find_map(|cookie| {
        let first = cookie.split(';').next()?;
        let (cookie_name, value) = first.split_once('=')?;
        (cookie_name.trim() == name).then(|| value.trim().to_string())
    })
}

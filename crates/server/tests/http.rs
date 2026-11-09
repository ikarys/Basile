use alert_sleuth_domain::RoleMapping;
use alert_sleuth_server::config::Config;
use alert_sleuth_server::tools::Registry;
use alert_sleuth_server::{AppState, app};
use alert_sleuth_store::{audit, sessions, users};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use http_body_util::BodyExt;
use std::sync::Arc;
use tower::ServiceExt;

async fn state() -> AppState {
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
        llm: None,
        mcp_file: None,
    };

    AppState {
        pool,
        config: Arc::new(config),
        oidc: None,
        tools: Arc::new(Registry::new(Vec::new()).expect("empty registry")),
        llm: None,
        mcp: Arc::new(Vec::new()),
    }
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

    (token, session.csrf_token.to_string())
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
async fn healthz_returns_ok() {
    let state = state().await;
    let response = request(state, get("/healthz")).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_text(response).await, "ok");
}

#[tokio::test]
async fn readyz_returns_ok() {
    let state = state().await;
    let response = request(state, get("/readyz")).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_text(response).await, "ok");
}

#[tokio::test]
async fn unknown_route_returns_404() {
    let state = state().await;
    let response = request(state, get("/nope")).await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn api_me_without_cookie_returns_401() {
    let state = state().await;
    let response = request(state, get("/api/me")).await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn api_me_with_viewer_session_returns_roles() {
    let state = state().await;
    let (token, _csrf) = login(&state, &["viewer"], chrono::Duration::hours(1)).await;
    let cookie = format!("as_session={token}");

    let response = request(state, get_with_cookie("/api/me", &cookie)).await;

    assert_eq!(response.status(), StatusCode::OK);
    let body = body_text(response).await;
    let value: serde_json::Value = serde_json::from_str(&body).expect("json body");
    assert_eq!(value["roles"], serde_json::json!(["viewer"]));
}

#[tokio::test]
async fn api_me_with_expired_session_returns_401() {
    let state = state().await;
    let (token, _csrf) = login(&state, &["viewer"], chrono::Duration::minutes(-1)).await;
    let cookie = format!("as_session={token}");

    let response = request(state, get_with_cookie("/api/me", &cookie)).await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn api_me_with_empty_roles_returns_403() {
    let state = state().await;
    let (token, _csrf) = login(&state, &[], chrono::Duration::hours(1)).await;
    let cookie = format!("as_session={token}");

    let response = request(state, get_with_cookie("/api/me", &cookie)).await;

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn logout_requires_csrf_and_records_audit() {
    let state = state().await;
    let (token, csrf) = login(&state, &["admin"], chrono::Duration::hours(1)).await;
    let cookie = format!("as_session={token}");

    let mut conn = state.pool.acquire().await.expect("acquire connection");
    let session = sessions::find_valid(&mut conn, &token)
        .await
        .expect("find session")
        .expect("session exists");
    let user = users::get(&mut conn, session.user_id.0)
        .await
        .expect("get user")
        .expect("user exists");
    let subject = user.subject.to_string();

    let response = request(
        state.clone(),
        post_with_cookie("/auth/logout", &cookie, None),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = request(
        state.clone(),
        post_with_cookie("/auth/logout", &cookie, Some("wrong")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = request(
        state.clone(),
        post_with_cookie("/auth/logout", &cookie, Some(&csrf)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let response = request(state.clone(), get_with_cookie("/api/me", &cookie)).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let events = audit::list(
        &mut conn,
        &audit::AuditFilter {
            actor: Some(&subject),
            action: None,
            before_id: None,
            limit: 10,
        },
    )
    .await
    .expect("list audit events");

    assert!(
        events
            .iter()
            .any(|event| event.action.to_string() == "auth.logout")
    );
}

#[tokio::test]
async fn login_without_oidc_returns_404() {
    let state = state().await;
    let response = request(state, get("/auth/login")).await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

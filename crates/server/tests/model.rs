mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use basile_connectors::llm::LlmConfig;
use basile_domain::Access;
use basile_server::AppState;
use basile_store::llm_setting::{self, KeyChange};
use basile_store::secret_box::SecretBox;
use common::*;
use serde_json::{Value, json};
use tokio::sync::{Mutex, MutexGuard};

/// The table holds one row shared by every test of this binary: they run one at a time.
static TABLE: Mutex<()> = Mutex::const_new(());

struct Who {
    cookie: String,
    csrf: String,
}

/// A state over an empty `llm_setting` table, plus the guard that keeps other tests off it.
async fn fresh(
    mutate: impl FnOnce(&mut basile_server::config::Config),
) -> (AppState, MutexGuard<'static, ()>) {
    let guard = TABLE.lock().await;
    let state = state_with(mutate, |_| {}).await;
    sqlx::query("DELETE FROM llm_setting")
        .execute(&state.pool)
        .await
        .expect("empty table");
    (state, guard)
}

async fn who(state: &AppState, platform_admin: bool) -> Who {
    let access = Access {
        platform_admin,
        memberships: vec![],
    };
    let (_, cookie, csrf) = login_with(state, &access, time::Duration::hours(1)).await;
    Who { cookie, csrf }
}

async fn send(
    state: &AppState,
    who: &Who,
    method: Method,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(method)
        .uri("/api/model")
        .header("cookie", &who.cookie)
        .header("x-csrf-token", &who.csrf)
        .header("content-type", "application/json")
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .expect("request");
    let response = request(state.clone(), req).await;
    let status = response.status();
    let text = body_text(response).await;
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

async fn put(state: &AppState, who: &Who, body: Value) -> (StatusCode, Value) {
    send(state, who, Method::PUT, Some(body)).await
}

async fn show(state: &AppState, who: &Who) -> Value {
    let (status, body) = send(state, who, Method::GET, None).await;
    assert_eq!(status, StatusCode::OK);
    body
}

async fn stored_key(state: &AppState) -> Option<Vec<u8>> {
    sqlx::query_scalar("SELECT api_key FROM llm_setting")
        .fetch_optional(&state.pool)
        .await
        .expect("read table")
        .flatten()
}

async fn rows(state: &AppState) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM llm_setting")
        .fetch_one(&state.pool)
        .await
        .expect("count")
}

#[tokio::test]
async fn put_then_get_never_exposes_the_key() {
    let (state, _guard) = fresh(|_| {}).await;
    let admin = who(&state, true).await;
    let key = format!("sk-{}", uuid::Uuid::new_v4());

    let (status, _) = put(
        &state,
        &admin,
        json!({ "base_url": "https://llm.example/v1/", "model": " m1 ", "api_key": key }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (_, text) = {
        let req = Request::builder()
            .uri("/api/model")
            .header("cookie", &admin.cookie)
            .body(Body::empty())
            .expect("request");
        let response = request(state.clone(), req).await;
        (response.status(), body_text(response).await)
    };
    assert!(!text.contains(&key));
    let body: Value = serde_json::from_str(&text).expect("json");
    assert_eq!(
        body,
        json!({
            "source": "database",
            "base_url": "https://llm.example/v1",
            "model": "m1",
            "has_api_key": true,
            "can_store_key": true,
        })
    );

    let sealed = stored_key(&state).await.expect("stored key");
    assert!(
        !sealed
            .windows(key.len())
            .any(|window| window == key.as_bytes())
    );
    let details: Vec<String> =
        sqlx::query_scalar("SELECT details::text FROM audit_event WHERE action = 'model.set'")
            .fetch_all(&state.pool)
            .await
            .expect("audit");
    assert!(!details.is_empty());
    assert!(!details.iter().any(|d| d.contains(&key)));
    let last: Value = serde_json::from_str(details.last().unwrap()).expect("details");
    assert_eq!(
        last,
        json!({ "base_url": "https://llm.example/v1", "model": "m1", "has_api_key": true })
    );
}

#[tokio::test]
async fn key_is_kept_when_absent_and_removed_when_empty() {
    let (state, _guard) = fresh(|_| {}).await;
    let admin = who(&state, true).await;
    let base = json!({ "base_url": "http://llm.example", "model": "m" });

    let mut with_key = base.clone();
    with_key["api_key"] = json!("k1");
    assert_eq!(
        put(&state, &admin, with_key).await.0,
        StatusCode::NO_CONTENT
    );
    let first = stored_key(&state).await.expect("key stored");

    let mut renamed = base.clone();
    renamed["model"] = json!("m2");
    assert_eq!(put(&state, &admin, renamed).await.0, StatusCode::NO_CONTENT);
    assert_eq!(stored_key(&state).await, Some(first.clone()));
    assert_eq!(show(&state, &admin).await["model"], "m2");

    let mut replaced = base.clone();
    replaced["api_key"] = json!("k2");
    assert_eq!(
        put(&state, &admin, replaced).await.0,
        StatusCode::NO_CONTENT
    );
    assert_ne!(stored_key(&state).await, Some(first));

    let mut removed = base.clone();
    removed["api_key"] = json!("");
    assert_eq!(put(&state, &admin, removed).await.0, StatusCode::NO_CONTENT);
    assert_eq!(stored_key(&state).await, None);
    assert_eq!(show(&state, &admin).await["has_api_key"], false);
}

#[tokio::test]
async fn key_without_secrets_key_is_refused() {
    let (state, _guard) = fresh(|config| config.secrets = None).await;
    let admin = who(&state, true).await;

    let (status, body) = put(
        &state,
        &admin,
        json!({ "base_url": "http://llm.example", "model": "m", "api_key": "k" }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "secrets_key_missing");
    assert_eq!(rows(&state).await, 0);
    assert_eq!(show(&state, &admin).await["can_store_key"], false);

    let (status, _) = put(
        &state,
        &admin,
        json!({ "base_url": "http://llm.example", "model": "m" }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn invalid_input_is_refused() {
    let (state, _guard) = fresh(|_| {}).await;
    let admin = who(&state, true).await;
    let long_url = format!("https://{}.example", "a".repeat(2000));
    let cases = [
        json!({ "base_url": "ftp://x", "model": "m" }),
        json!({ "base_url": "not a url", "model": "m" }),
        json!({ "base_url": "http://", "model": "m" }),
        json!({ "base_url": "file:///etc/passwd", "model": "m" }),
        json!({ "base_url": long_url, "model": "m" }),
        json!({ "base_url": "http://llm.example", "model": "  " }),
        json!({ "base_url": "http://llm.example", "model": "m".repeat(201) }),
        json!({ "base_url": "http://llm.example", "model": "m", "api_key": "k".repeat(4001) }),
    ];
    for body in cases {
        let (status, error) = put(&state, &admin, body.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(error["error"], "invalid_input", "{body}");
    }
    assert_eq!(rows(&state).await, 0);
}

#[tokio::test]
async fn non_admin_is_forbidden() {
    let (state, _guard) = fresh(|_| {}).await;
    let user = who(&state, false).await;

    let (status, _) = send(&state, &user, Method::GET, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = put(
        &state,
        &user,
        json!({ "base_url": "http://llm.example", "model": "m" }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(rows(&state).await, 0);
}

#[tokio::test]
async fn environment_wins_and_blocks_writes() {
    let (state, _guard) = fresh(|config| {
        config.llm = Some(config.llm_tuning.config(
            "https://env.example".to_string(),
            "env-model".to_string(),
            Some("env-key".to_string()),
        ));
    })
    .await;
    let admin = who(&state, true).await;

    let body = show(&state, &admin).await;
    assert_eq!(body["source"], "environment");
    assert_eq!(body["base_url"], "https://env.example");
    assert_eq!(body["model"], "env-model");
    assert_eq!(body["has_api_key"], true);
    assert!(!body.to_string().contains("env-key"));

    let (status, error) = put(
        &state,
        &admin,
        json!({ "base_url": "http://llm.example", "model": "m" }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error["error"], "managed_by_environment");
    assert_eq!(rows(&state).await, 0);
}

#[tokio::test]
async fn put_replaces_the_client_without_restart() {
    let (state, _guard) = fresh(|_| {}).await;
    let admin = who(&state, true).await;
    assert_eq!(show(&state, &admin).await["source"], "none");
    assert!(state.llm.get().is_none());

    for model in ["first", "second"] {
        let (status, _) = put(
            &state,
            &admin,
            json!({ "base_url": "http://llm.example/", "model": model, "api_key": "k" }),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let llm = state.llm.get().expect("client after save");
        assert_eq!(llm.model(), model);
        assert_eq!(llm.base_url(), "http://llm.example");
        assert_eq!(state.precinct().llm.expect("engine client").model(), model);
    }
}

#[tokio::test]
async fn row_sealed_with_another_key_leaves_ai_off() {
    let (state, _guard) = fresh(|_| {}).await;
    let other =
        SecretBox::from_base64("CAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAg=").expect("key");
    let mut conn = state.pool.acquire().await.expect("connection");
    llm_setting::set(
        &mut conn,
        "http://llm.example",
        "m",
        &KeyChange::Set(llm_setting::seal_key(&other, "k")),
    )
    .await
    .expect("insert");
    drop(conn);

    state
        .llm
        .set(Some(std::sync::Arc::new(basile_connectors::llm::Llm::new(
            LlmConfig {
                base_url: "http://stale.example".into(),
                api_key: None,
                model: "stale".into(),
                max_tokens: 1,
                timeout: std::time::Duration::from_secs(1),
                plan_effort: None,
            },
        ))));
    basile_server::model::reload(&state).await.expect("reload");
    assert!(state.llm.get().is_none());

    let mut keyless = state.clone();
    let mut config = (*keyless.config).clone();
    config.secrets = None;
    keyless.config = std::sync::Arc::new(config);
    basile_server::model::reload(&keyless)
        .await
        .expect("reload");
    assert!(keyless.llm.get().is_none());
}

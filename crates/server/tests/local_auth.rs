mod common;

use alert_sleuth_server::AppState;
use alert_sleuth_server::local_auth::{hash_password, verify_password};
use alert_sleuth_store::local_accounts;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::*;
use sqlx::postgres::PgPool;

const PASSWORD: &str = "correct horse battery";

async fn local_state(ip_header: Option<&str>) -> AppState {
    state_with(
        |config| {
            config.auth_sources.local = true;
            // Always trust the header: without it every test would share one "ip:unknown" bucket,
            // and failures left in the shared test database would throttle later runs.
            config.client_ip_header = Some(ip_header.unwrap_or("x-forwarded-for").to_string());
        },
        |_| {},
    )
    .await
}

/// Account with a password set; the name is lowercase hex so it is unique per run.
async fn account(state: &AppState, admin: bool) -> String {
    let username = format!("u{}", uuid::Uuid::new_v4().simple());
    let mut conn = state.pool.acquire().await.expect("acquire");
    let (_, token) = local_accounts::create(&mut conn, &username, "Local User", None, admin)
        .await
        .expect("create account");
    let hash = hash_password(PASSWORD).expect("hash");
    local_accounts::consume_set_token(&mut conn, &token, &hash)
        .await
        .expect("consume")
        .expect("token valid");
    username
}

fn post_json(path: &str, body: serde_json::Value, ip: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json");
    let ip = ip.map_or_else(random_ip, str::to_string);
    builder = builder.header("x-forwarded-for", ip);
    builder.body(Body::from(body.to_string())).expect("request")
}

fn login_request(username: &str, password: &str, ip: Option<&str>) -> Request<Body> {
    post_json(
        "/auth/local/login",
        serde_json::json!({ "username": username, "password": password }),
        ip,
    )
}

/// A per-run address so failures left in the shared test database by earlier runs do not count.
fn random_ip() -> String {
    let id = uuid::Uuid::new_v4();
    let b = id.as_bytes();
    format!("10.{}.{}.{}", b[0], b[1], b[2])
}

async fn audit_outcomes(pool: &PgPool, actor: &str) -> Vec<(String, String)> {
    sqlx::query_as("SELECT action, outcome::text FROM audit_event WHERE actor = $1 ORDER BY id")
        .bind(actor)
        .fetch_all(pool)
        .await
        .expect("audit rows")
}

#[tokio::test]
async fn local_login_happy_path() {
    let state = local_state(None).await;
    let username = account(&state, true).await;

    let response = request(state.clone(), login_request(&username, PASSWORD, None)).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let cookie = cookie_value(response.headers(), "as_session").expect("session cookie");

    let me = request(
        state.clone(),
        get_with_cookie("/api/me", &format!("as_session={cookie}")),
    )
    .await;
    assert_eq!(me.status(), StatusCode::OK);
    let body = body_json(me).await;
    assert_eq!(body["subject"], format!("local:{username}"));
    assert_eq!(body["platform_admin"], true);

    let audit = audit_outcomes(&state.pool, &format!("local:{username}")).await;
    assert_eq!(audit, vec![("auth.login".to_string(), "ok".to_string())]);
}

#[tokio::test]
async fn login_without_access_looks_like_a_bad_password() {
    let state = local_state(None).await;
    let username = account(&state, false).await;
    let ip = random_ip();
    let valid = request(state.clone(), login_request(&username, PASSWORD, Some(&ip))).await;
    let wrong = request(state, login_request(&username, "not the password", None)).await;

    assert_eq!(valid.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(body_text(valid).await, body_text(wrong).await);
}

#[tokio::test]
async fn unknown_user_and_wrong_password_same_error() {
    let state = local_state(None).await;
    let username = account(&state, true).await;

    let wrong = request(
        state.clone(),
        login_request(&username, "not the password", None),
    )
    .await;
    let unknown = request(
        state,
        login_request(
            &format!("nobody-{}", uuid::Uuid::new_v4().simple()),
            "not the password",
            None,
        ),
    )
    .await;

    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(unknown.status(), StatusCode::UNAUTHORIZED);
    let wrong_body = body_json(wrong).await;
    assert_eq!(wrong_body, body_json(unknown).await);
    assert_eq!(wrong_body["error"], "invalid_credentials");
}

#[tokio::test]
async fn account_without_password_looks_like_unknown_user() {
    let state = local_state(None).await;
    let username = format!("u{}", uuid::Uuid::new_v4().simple());
    let mut conn = state.pool.acquire().await.expect("acquire");
    local_accounts::create(&mut conn, &username, "Pending", None, true)
        .await
        .expect("create");
    drop(conn);

    let response = request(state, login_request(&username, PASSWORD, None)).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(body_json(response).await["error"], "invalid_credentials");
}

#[tokio::test]
async fn overlong_username_is_invalid_credentials_not_a_server_error() {
    let state = local_state(None).await;
    // The unique prefix survives truncation, so reruns do not share a throttle key.
    let long = format!("a{}{}", uuid::Uuid::new_v4().simple(), "a".repeat(5000));

    let response = request(
        state.clone(),
        login_request(&long, "whatever password", None),
    )
    .await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(body_json(response).await["error"], "invalid_credentials");
    let stored: Vec<(String,)> = sqlx::query_as(
        "SELECT key FROM login_failure WHERE key LIKE 'user:a%' AND length(key) > 100",
    )
    .fetch_all(&state.pool)
    .await
    .expect("keys");
    assert!(stored.is_empty(), "failure keys must stay bounded");
}

#[tokio::test]
async fn stored_hash_is_argon2id() {
    let hash = hash_password(PASSWORD).expect("hash");
    assert!(hash.starts_with("$argon2id$"), "{hash}");
    assert!(verify_password(PASSWORD, &hash));
    assert!(!verify_password("another password", &hash));
}

#[tokio::test]
async fn throttle_after_five_failures() {
    let state = local_state(None).await;
    let username = account(&state, true).await;

    for _ in 0..5 {
        let response = request(
            state.clone(),
            login_request(&username, "wrong password!", None),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    let response = request(state.clone(), login_request(&username, PASSWORD, None)).await;

    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body_json(response).await["error"], "too_many_attempts");
    let audit = audit_outcomes(&state.pool, &format!("local:{username}")).await;
    assert_eq!(audit.last().expect("rows").1, "denied");
}

#[tokio::test]
async fn throttle_keys_on_client_ip_header() {
    let state = local_state(Some("x-forwarded-for")).await;
    let attacker = random_ip();
    let bystander = random_ip();
    let victim = account(&state, true).await;

    for i in 0..20 {
        // Spoofed leading entries must not matter: only the rightmost value is trusted.
        let forwarded = format!("9.9.9.{i}, {attacker}");
        let response = request(
            state.clone(),
            login_request(
                &format!("guess-{i}-{attacker}"),
                "wrong password!",
                Some(&forwarded),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "attempt {i}");
    }

    let other = request(
        state.clone(),
        login_request(&victim, PASSWORD, Some(&bystander)),
    )
    .await;
    assert_eq!(other.status(), StatusCode::NO_CONTENT);
    let blocked = request(
        state,
        login_request(
            "one-more-guess",
            "wrong password!",
            Some(&format!("1.2.3.4, {attacker}")),
        ),
    )
    .await;
    assert_eq!(blocked.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn set_password_rejects_short_and_reused_token() {
    let state = local_state(None).await;
    let username = format!("u{}", uuid::Uuid::new_v4().simple());
    let mut conn = state.pool.acquire().await.expect("acquire");
    let (_, token) = local_accounts::create(&mut conn, &username, "New", None, true)
        .await
        .expect("create");
    drop(conn);
    let set = |token: &str, password: &str| {
        post_json(
            "/auth/local/set-password",
            serde_json::json!({ "token": token, "password": password }),
            None,
        )
    };

    let short = request(state.clone(), set(&token, "short")).await;
    assert_eq!(short.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body_json(short).await["error"], "password_too_short");

    let ok = request(state.clone(), set(&token, PASSWORD)).await;
    assert_eq!(ok.status(), StatusCode::NO_CONTENT);
    let reused = request(state.clone(), set(&token, "another long password")).await;
    assert_eq!(reused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body_json(reused).await["error"], "invalid_token");
    let bogus = request(state.clone(), set("nonsense", PASSWORD)).await;
    assert_eq!(body_json(bogus).await["error"], "invalid_token");

    let login = request(state.clone(), login_request(&username, PASSWORD, None)).await;
    assert_eq!(login.status(), StatusCode::NO_CONTENT);
    let audit = audit_outcomes(&state.pool, &format!("local:{username}")).await;
    assert!(audit.contains(&("account.password_set".to_string(), "ok".to_string())));
}

#[tokio::test]
async fn auth_sources_endpoint_is_public() {
    let state = local_state(None).await;
    let response = request(state, get("/auth/sources")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        body_json(response).await,
        serde_json::json!({ "oidc": true, "local": true })
    );
}

#[tokio::test]
async fn local_routes_are_absent_when_local_is_disabled() {
    let state = state().await;
    let response = request(state, login_request("anyone", PASSWORD, None)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn secrets_never_reach_audit_rows() {
    let state = local_state(None).await;
    let username = account(&state, true).await;
    request(
        state.clone(),
        login_request(&username, "hunter2 hunter2 hunter2", None),
    )
    .await;
    let leaked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_event WHERE actor = $1 AND details::text LIKE '%hunter2%'",
    )
    .bind(format!("local:{username}"))
    .fetch_one(&state.pool)
    .await
    .expect("count");
    assert_eq!(leaked, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_guesses_cannot_outrun_the_user_limit() {
    let state = local_state(None).await;
    let username = account(&state, true).await;

    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..12 {
        let state = state.clone();
        let username = username.clone();
        tasks.spawn(async move {
            request(state, login_request(&username, "wrong password!", None))
                .await
                .status()
        });
    }
    let mut verified = 0;
    let mut throttled = 0;
    while let Some(status) = tasks.join_next().await {
        match status.expect("task") {
            StatusCode::UNAUTHORIZED => verified += 1,
            StatusCode::TOO_MANY_REQUESTS => throttled += 1,
            other => panic!("unexpected {other}"),
        }
    }

    assert_eq!(verified, 5);
    assert_eq!(throttled, 7);
}

#[tokio::test]
async fn set_password_checks_the_token_before_the_password() {
    let state = local_state(None).await;
    // A short password with an unknown token must be answered as an invalid token: the
    // token is validated first, so junk requests never reach the (expensive) hashing step.
    let response = request(
        state,
        post_json(
            "/auth/local/set-password",
            serde_json::json!({ "token": "nonsense", "password": "short" }),
            None,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body_json(response).await["error"], "invalid_token");
}

#[tokio::test]
async fn audit_actor_of_an_invalid_username_is_a_placeholder() {
    let state = local_state(None).await;
    let nonce = uuid::Uuid::new_v4().simple();
    let bad = format!("evil\nname-{nonce}");

    request(state.clone(), login_request(&bad, "wrong password!", None)).await;

    let raw: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_event WHERE actor LIKE $1")
        .bind(format!("%{nonce}%"))
        .fetch_one(&state.pool)
        .await
        .expect("count");
    assert_eq!(raw, 0, "raw username must not reach the audit actor");
}

#[tokio::test]
async fn successful_logins_do_not_consume_the_ip_budget() {
    let state = local_state(None).await;
    let username = account(&state, true).await;
    let ip = random_ip();

    for i in 0..25 {
        let response = request(state.clone(), login_request(&username, PASSWORD, Some(&ip))).await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT, "login {i}");
    }
    let wrong = request(
        state,
        login_request(&username, "wrong password!", Some(&ip)),
    )
    .await;

    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
}

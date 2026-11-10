mod common;

use alert_sleuth_domain::TeamRole;
use alert_sleuth_server::config::OidcConfig;
use alert_sleuth_server::oidc::Oidc;
use alert_sleuth_server::{AppState, app};
use axum::Router;
use axum::body::to_bytes;
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::{Json, Response};
use axum::routing::{get, post};
use common::*;
use openidconnect::core::{
    CoreGenderClaim, CoreJsonWebKeySet, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm,
    CoreRsaPrivateSigningKey,
};
use openidconnect::{
    AdditionalClaims, Audience, IdToken, IdTokenClaims, IssuerUrl, JsonWebKeyId, Nonce,
    PrivateSigningKey, StandardClaims, SubjectIdentifier,
};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::postgres::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Mutex;
use tower::ServiceExt;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Groups {
    groups: Vec<String>,
}

impl AdditionalClaims for Groups {}

#[derive(Debug)]
struct Idp {
    nonce: String,
    challenge: String,
    audience: String,
    groups: Vec<String>,
    subject: String,
    verifier_seen: Option<String>,
}

#[derive(Clone)]
struct IdpState {
    idp: Arc<Mutex<Idp>>,
    key: Arc<CoreRsaPrivateSigningKey>,
    base: String,
}

/// Generated once per test binary rather than committed: a private key in the tree trips
/// secret scanners and teaches nothing.
fn idp_key_pem() -> &'static str {
    static PEM: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PEM.get_or_init(|| {
        use rsa::pkcs1::{EncodeRsaPrivateKey, LineEnding};
        let key =
            rsa::RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048).expect("generate idp key");
        key.to_pkcs1_pem(LineEnding::LF)
            .expect("encode idp key")
            .to_string()
    })
}

async fn setup(admin_groups: &[&str]) -> (AppState, Arc<Mutex<Idp>>) {
    setup_with_secure(admin_groups, false).await
}

async fn setup_with_secure(
    admin_groups: &[&str],
    cookie_secure: bool,
) -> (AppState, Arc<Mutex<Idp>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake idp");
    let port = listener.local_addr().expect("fake idp local addr").port();
    let base = format!("http://127.0.0.1:{port}");

    let idp = Arc::new(Mutex::new(Idp {
        nonce: String::new(),
        challenge: String::new(),
        audience: "alert-sleuth".to_string(),
        groups: Vec::new(),
        subject: String::new(),
        verifier_seen: None,
    }));

    let key =
        CoreRsaPrivateSigningKey::from_pem(idp_key_pem(), Some(JsonWebKeyId::new("test".into())))
            .expect("load idp signing key");
    let jwks = CoreJsonWebKeySet::new(vec![key.as_verification_key()]);
    let jwks_json = serde_json::to_value(&jwks).expect("serialize jwks");
    let config_json = serde_json::json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "jwks_uri": format!("{base}/jwks"),
        "response_types_supported": ["code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["RS256"]
    });

    let idp_state = IdpState {
        idp: idp.clone(),
        key: Arc::new(key),
        base: base.clone(),
    };

    let router = Router::new()
        .route(
            "/.well-known/openid-configuration",
            get(move || async move { Json(config_json.clone()) }),
        )
        .route("/jwks", get(move || async move { Json(jwks_json.clone()) }))
        .route("/token", post(token_handler))
        .with_state(idp_state);

    tokio::spawn(async move {
        axum::serve(listener, router)
            .into_future()
            .await
            .expect("fake idp serves");
    });

    let oidc_config = OidcConfig {
        issuer_url: base,
        client_id: "alert-sleuth".to_string(),
        client_secret: Some("test-secret".to_string()),
        scopes: vec![
            "openid".to_string(),
            "email".to_string(),
            "profile".to_string(),
        ],
        groups_claim: "groups".to_string(),
    };

    let oidc = Oidc::discover(&oidc_config, "http://localhost/auth/callback".into())
        .await
        .expect("oidc discovery");

    let state = state_with(
        |config| {
            config.oidc = Some(oidc_config);
            config.cookie_secure = cookie_secure;
            config.platform_admin_groups =
                admin_groups.iter().map(|group| group.to_string()).collect();
        },
        |state| state.oidc = Some(Arc::new(oidc)),
    )
    .await;

    (state, idp)
}

async fn start_login(app: &Router) -> (String, HashMap<String, String>) {
    let request = Request::builder()
        .uri("/auth/login")
        .body(axum::body::Body::empty())
        .expect("build login request");

    let response = app
        .clone()
        .oneshot(request)
        .await
        .expect("login request succeeds");
    assert!(response.status().is_redirection());

    let location = response
        .headers()
        .get("location")
        .expect("login redirect has location")
        .to_str()
        .expect("location is text")
        .to_string();

    let url = Url::parse(&location).expect("parse authorize url");
    let params: HashMap<String, String> = url
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();

    let login_cookie = cookie_value(response.headers(), "as_login").expect("login cookie is set");

    (login_cookie, params)
}

async fn callback(app: &Router, cookie: Option<&str>, query: &str) -> Response {
    let mut builder = Request::builder().uri(format!("/auth/callback{query}"));
    if let Some(cookie) = cookie {
        builder = builder.header("cookie", format!("as_login={cookie}"));
    }

    let request = builder
        .body(axum::body::Body::empty())
        .expect("build callback request");

    app.clone()
        .oneshot(request)
        .await
        .expect("callback request succeeds")
}

async fn callback_with_state(
    app: &Router,
    cookie: &str,
    params: &HashMap<String, String>,
) -> Response {
    let state = params.get("state").cloned().expect("state param");
    callback(app, Some(cookie), &format!("?code=test-code&state={state}")).await
}

async fn arm(
    idp: &Mutex<Idp>,
    params: &HashMap<String, String>,
    tweak: impl FnOnce(&mut Idp),
) -> String {
    let subject = format!("oidc-{}", uuid::Uuid::new_v4());
    let mut idp = idp.lock().await;
    idp.nonce = params.get("nonce").cloned().expect("nonce param");
    idp.challenge = params
        .get("code_challenge")
        .cloned()
        .expect("code_challenge param");
    idp.audience = "alert-sleuth".to_string();
    idp.groups = vec!["ops-admins".to_string()];
    idp.subject = subject.clone();
    tweak(&mut idp);
    subject
}

async fn audit_rows(pool: &PgPool, subject: &str) -> Vec<(String, String)> {
    sqlx::query_as::<_, (String, String)>(
        "SELECT action, outcome::text FROM audit_event WHERE actor = $1 ORDER BY id",
    )
    .bind(subject)
    .fetch_all(pool)
    .await
    .expect("query audit rows")
}

fn base64url_sha256(input: &str) -> String {
    let digest = Sha256::digest(input);
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

    let mut out = String::new();
    for chunk in digest.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;

        out.push(ALPHABET[(n >> 18) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[((n >> 6) & 0x3f) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(n & 0x3f) as usize] as char);
        }
    }
    out
}

async fn token_handler(
    State(state): State<IdpState>,
    body: String,
) -> (StatusCode, Json<serde_json::Value>) {
    let form: HashMap<String, String> = match serde_urlencoded::from_str(&body) {
        Ok(form) => form,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": "invalid_request"})),
            );
        }
    };

    let mut idp = state.idp.lock().await;
    let verifier = form.get("code_verifier").cloned().unwrap_or_default();
    idp.verifier_seen = Some(verifier.clone());

    if base64url_sha256(&verifier) != idp.challenge {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "invalid_grant"})),
        );
    }

    let now = chrono::Utc::now();
    let claims = IdTokenClaims::new(
        IssuerUrl::new(state.base.clone()).expect("issuer url"),
        vec![Audience::new(idp.audience.clone())],
        now + chrono::Duration::minutes(5),
        now,
        StandardClaims::new(SubjectIdentifier::new(idp.subject.clone())),
        Groups {
            groups: idp.groups.clone(),
        },
    )
    .set_nonce(Some(Nonce::new(idp.nonce.clone())));

    let id_token = IdToken::<
        Groups,
        CoreGenderClaim,
        CoreJweContentEncryptionAlgorithm,
        CoreJwsSigningAlgorithm,
    >::new(
        claims,
        state.key.as_ref(),
        CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256,
        None,
        None,
    )
    .expect("sign id token");

    (
        StatusCode::OK,
        Json(serde_json::json!({
            "access_token": "at",
            "token_type": "Bearer",
            "expires_in": 300,
            "id_token": serde_json::to_value(&id_token).expect("serialize id token")
        })),
    )
}

#[tokio::test]
async fn login_round_trip_creates_session_and_audit() {
    let (state, idp) = setup(&["ops-admins"]).await;
    let pool = state.pool.clone();
    let app = app(state);

    let (login_cookie, params) = start_login(&app).await;
    let subject = arm(&idp, &params, |_| {}).await;

    let response = callback_with_state(&app, &login_cookie, &params).await;

    assert!(response.status().is_redirection());
    assert_eq!(
        response
            .headers()
            .get("location")
            .expect("callback redirect location"),
        "/"
    );

    let cookies = set_cookies(&response);
    let session_cookie = cookie_named(&cookies, "as_session").expect("session cookie");
    assert!(has_cookie(&cookies, "as_login"));

    let me_request = Request::builder()
        .uri("/api/me")
        .header("cookie", format!("as_session={session_cookie}"))
        .body(axum::body::Body::empty())
        .expect("build me request");

    let me_response = app
        .clone()
        .oneshot(me_request)
        .await
        .expect("me request succeeds");
    assert_eq!(me_response.status(), StatusCode::OK);

    let body = to_bytes(me_response.into_body(), usize::MAX)
        .await
        .expect("read me body");
    let me: serde_json::Value = serde_json::from_slice(&body).expect("parse me json");
    assert_eq!(me.get("platform_admin"), Some(&serde_json::json!(true)));

    let verifier = idp
        .lock()
        .await
        .verifier_seen
        .clone()
        .expect("idp saw code verifier");
    assert_eq!(
        base64url_sha256(&verifier),
        params
            .get("code_challenge")
            .cloned()
            .expect("code_challenge param")
    );

    let rows = audit_rows(&pool, &subject).await;
    assert_eq!(rows, vec![("auth.login".to_string(), "ok".to_string())]);
}

#[tokio::test]
async fn callback_with_wrong_state_is_rejected() {
    let (state, idp) = setup(&["ops-admins"]).await;
    let app = app(state);

    let (login_cookie, params) = start_login(&app).await;
    arm(&idp, &params, |_| {}).await;

    let response = callback(
        &app,
        Some(&login_cookie),
        "?code=test-code&state=wrong-state",
    )
    .await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let cookies = set_cookies(&response);
    assert!(!has_cookie(&cookies, "as_session"));
}

#[tokio::test]
async fn callback_without_login_cookie_is_rejected() {
    let (state, _idp) = setup(&["ops-admins"]).await;
    let app = app(state);

    let response = callback(&app, None, "?code=test-code&state=state").await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let cookies = set_cookies(&response);
    assert!(!has_cookie(&cookies, "as_session"));
}

#[tokio::test]
async fn id_token_with_wrong_nonce_is_rejected() {
    let (state, idp) = setup(&["ops-admins"]).await;
    let app = app(state);

    let (login_cookie, params) = start_login(&app).await;
    arm(&idp, &params, |idp| idp.nonce = "other".to_string()).await;

    let response = callback_with_state(&app, &login_cookie, &params).await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let cookies = set_cookies(&response);
    assert!(!has_cookie(&cookies, "as_session"));
}

#[tokio::test]
async fn id_token_for_another_audience_is_rejected() {
    let (state, idp) = setup(&["ops-admins"]).await;
    let app = app(state);

    let (login_cookie, params) = start_login(&app).await;
    arm(&idp, &params, |idp| {
        idp.audience = "someone-else".to_string()
    })
    .await;

    let response = callback_with_state(&app, &login_cookie, &params).await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let cookies = set_cookies(&response);
    assert!(!has_cookie(&cookies, "as_session"));
}

#[tokio::test]
async fn pkce_mismatch_is_rejected() {
    let (state, idp) = setup(&["ops-admins"]).await;
    let app = app(state);

    let (login_cookie, params) = start_login(&app).await;
    arm(&idp, &params, |idp| {
        idp.challenge = "wrong-challenge".to_string()
    })
    .await;

    let response = callback_with_state(&app, &login_cookie, &params).await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let cookies = set_cookies(&response);
    assert!(!has_cookie(&cookies, "as_session"));
}

#[tokio::test]
async fn unmapped_groups_are_denied_and_audited() {
    let (state, idp) = setup(&[]).await;
    let pool = state.pool.clone();
    let app = app(state);

    let (login_cookie, params) = start_login(&app).await;
    let subject = arm(&idp, &params, |idp| idp.groups = vec!["nobody".to_string()]).await;

    let response = callback_with_state(&app, &login_cookie, &params).await;

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let cookies = set_cookies(&response);
    assert!(!has_cookie(&cookies, "as_session"));

    let rows = audit_rows(&pool, &subject).await;
    assert_eq!(rows, vec![("auth.login".to_string(), "denied".to_string())]);
}

#[tokio::test]
async fn idp_error_param_is_rejected() {
    let (state, _idp) = setup(&["ops-admins"]).await;
    let app = app(state);

    let (login_cookie, params) = start_login(&app).await;
    let state = params.get("state").cloned().expect("state param");

    let response = callback(
        &app,
        Some(&login_cookie),
        &format!("?error=access_denied&state={state}"),
    )
    .await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let cookies = set_cookies(&response);
    assert!(!has_cookie(&cookies, "as_session"));
}

#[tokio::test]
async fn session_cookie_flags() {
    for cookie_secure in [false, true] {
        let (state, idp) = setup_with_secure(&["ops-admins"], cookie_secure).await;
        let app = app(state);

        let (login_cookie, params) = start_login(&app).await;
        arm(&idp, &params, |_| {}).await;

        let response = callback_with_state(&app, &login_cookie, &params).await;
        assert!(response.status().is_redirection());

        let cookies = set_cookies(&response);
        let header = cookies
            .iter()
            .find(|cookie| cookie.starts_with("as_session="))
            .expect("session cookie");

        assert!(header.contains("HttpOnly"), "session cookie has HttpOnly");
        assert!(
            header.contains("SameSite=Lax"),
            "session cookie has SameSite=Lax"
        );
        assert!(header.contains("Path=/"), "session cookie has Path=/");

        let has_secure = header
            .split(';')
            .map(|part| part.trim())
            .any(|attribute| attribute == "Secure");
        assert_eq!(has_secure, cookie_secure, "session cookie Secure attribute");
    }
}

#[tokio::test]
async fn oidc_login_maps_groups_to_teams() {
    let (state, idp) = setup(&[]).await;
    // Unique per run: the test database is shared across runs.
    let group = format!("sre-{}", uuid::Uuid::new_v4());
    let mut conn = state.pool.acquire().await.expect("acquire connection");
    let team =
        alert_sleuth_store::teams::create(&mut conn, &format!("team-{}", uuid::Uuid::new_v4()))
            .await
            .expect("create team");
    alert_sleuth_store::teams::set_groups(
        &mut conn,
        team.id.0,
        &[(group.clone(), TeamRole::Operator)],
    )
    .await
    .expect("map group");
    drop(conn);
    let app = app(state);

    let (login_cookie, params) = start_login(&app).await;
    arm(&idp, &params, |idp| idp.groups = vec![group.clone()]).await;
    let response = callback_with_state(&app, &login_cookie, &params).await;
    assert!(response.status().is_redirection());
    let session = cookie_named(&set_cookies(&response), "as_session").expect("session cookie");

    let request = Request::builder()
        .uri("/api/me")
        .header("cookie", format!("as_session={session}"))
        .body(axum::body::Body::empty())
        .expect("build me request");
    let me = body_json(app.oneshot(request).await.expect("me request")).await;

    assert_eq!(me["platform_admin"], false);
    assert_eq!(
        me["memberships"],
        serde_json::json!([{
            "team_id": team.id.0,
            "team_name": team.name.to_string(),
            "role": "operator"
        }])
    );
}

#[tokio::test]
async fn oidc_platform_admin_group() {
    let (state, idp) = setup(&["ops-admins"]).await;
    let app = app(state);

    let (login_cookie, params) = start_login(&app).await;
    arm(&idp, &params, |_| {}).await;
    let response = callback_with_state(&app, &login_cookie, &params).await;
    let session = cookie_named(&set_cookies(&response), "as_session").expect("session cookie");

    let request = Request::builder()
        .uri("/api/me")
        .header("cookie", format!("as_session={session}"))
        .body(axum::body::Body::empty())
        .expect("build me request");
    let me = body_json(app.oneshot(request).await.expect("me request")).await;

    assert_eq!(me["platform_admin"], true);
}

/// Guards against an IdP user taking over a local account by presenting its "local:" subject.
#[tokio::test]
async fn oidc_subject_with_local_prefix_is_refused() {
    let (state, idp) = setup(&["ops-admins"]).await;
    let pool = state.pool.clone();
    let app = app(state);

    let (login_cookie, params) = start_login(&app).await;
    let subject = format!("local:{}", uuid::Uuid::new_v4());
    arm(&idp, &params, |idp| idp.subject = subject.clone()).await;

    let response = callback_with_state(&app, &login_cookie, &params).await;

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(!has_cookie(&set_cookies(&response), "as_session"));
    let rows = audit_rows(&pool, &subject).await;
    assert_eq!(rows, vec![("auth.login".to_string(), "denied".to_string())]);
}

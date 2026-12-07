mod common;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::{Form, State};
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine;
use basile_domain::Access;
use basile_domain::tools::{Layer, Switches, ToolCategory};
use basile_precinct::toolset::snapshot_toolset;
use basile_server::AppState;
use basile_store::mcp_oauth::{self, PendingConnect};
use basile_store::{mcp_servers, teams, tool_policy};
use common::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// What the fake authorization server and MCP server saw and issued.
#[derive(Default)]
struct Log {
    /// Authorization code -> the PKCE challenge the browser carried to `/authorize`.
    challenges: HashMap<String, String>,
    live_access: HashSet<String>,
    live_refresh: HashSet<String>,
    issued: Vec<String>,
    /// Every refresh token presented at `/token`, in order.
    refreshes: Vec<String>,
    invalid_grants: usize,
    registrations: usize,
    client_secrets: Vec<String>,
    /// `Authorization` headers that reached the authorization server.
    as_authorizations: Vec<String>,
    /// Bearer tokens that reached the MCP server.
    mcp_bearers: Vec<String>,
}

impl Log {
    fn issue(&mut self) -> Value {
        let access = format!("at-{}", Uuid::new_v4().simple());
        let refresh = format!("rt-{}", Uuid::new_v4().simple());
        self.live_access.insert(access.clone());
        self.live_refresh.insert(refresh.clone());
        self.issued.extend([access.clone(), refresh.clone()]);
        json!({
            "access_token": access,
            "token_type": "bearer",
            "expires_in": 3600,
            "refresh_token": refresh,
        })
    }
}

type Shared = Arc<Mutex<Log>>;

struct Fake {
    issuer: String,
    mcp_url: String,
    log: Shared,
}

fn s256(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn oauth_error(code: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        axum::Json(json!({ "error": code })),
    )
        .into_response()
}

async fn token(
    State(log): State<Shared>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let authorization = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    let mut log = log.lock().expect("log");
    log.as_authorizations
        .extend(authorization.map(str::to_string));
    match form.get("grant_type").map(String::as_str) {
        Some("authorization_code") => {
            let code = form.get("code").cloned().unwrap_or_default();
            let verifier = form.get("code_verifier").cloned().unwrap_or_default();
            match log.challenges.remove(&code) {
                Some(challenge) if challenge == s256(&verifier) => {
                    axum::Json(log.issue()).into_response()
                }
                _ => oauth_error("invalid_grant"),
            }
        }
        Some("refresh_token") => {
            let presented = form.get("refresh_token").cloned().unwrap_or_default();
            log.refreshes.push(presented.clone());
            if log.live_refresh.remove(&presented) {
                axum::Json(log.issue()).into_response()
            } else {
                log.invalid_grants += 1;
                oauth_error("invalid_grant")
            }
        }
        _ => oauth_error("unsupported_grant_type"),
    }
}

/// A slow token endpoint, so that two refreshes overlap unless something serializes them.
async fn slow_token(
    state: State<Shared>,
    headers: HeaderMap,
    form: Form<HashMap<String, String>>,
) -> Response {
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    token(state, headers, form).await
}

async fn register(
    State(log): State<Shared>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    let mut log = log.lock().expect("log");
    log.registrations += 1;
    log.as_authorizations.extend(
        headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string),
    );
    let secret = format!("cs-{}", Uuid::new_v4().simple());
    log.client_secrets.push(secret.clone());
    (
        StatusCode::CREATED,
        axum::Json(json!({
            "client_id": format!("client-{}", log.registrations),
            "client_secret": secret,
            "redirect_uris": body["redirect_uris"],
            "token_endpoint_auth_method": "client_secret_post",
        })),
    )
        .into_response()
}

async fn mcp(
    State((log, metadata)): State<(Shared, String)>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_string);
    let authorized = {
        let mut log = log.lock().expect("log");
        log.mcp_bearers.extend(bearer.clone());
        bearer.is_some_and(|b| log.live_access.contains(&b))
    };
    if !authorized {
        return (
            StatusCode::UNAUTHORIZED,
            [(
                header::WWW_AUTHENTICATE,
                format!("Bearer resource_metadata=\"{metadata}\""),
            )],
        )
            .into_response();
    }
    let req: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let Some(id) = req.get("id").cloned() else {
        return StatusCode::ACCEPTED.into_response();
    };
    let result = match req["method"].as_str() {
        Some("initialize") => json!({
            "protocolVersion": req["params"]["protocolVersion"],
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "fake", "version": "0" },
        }),
        _ => json!({ "tools": [{
            "name": "search",
            "description": "Search",
            "inputSchema": { "type": "object" },
        }]}),
    };
    axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })).into_response()
}

/// A fake authorization server and, on another port, the MCP server it protects.
async fn fake(slow_refresh: bool) -> Fake {
    let log = Shared::default();
    let as_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake AS");
    let issuer = format!("http://{}", as_listener.local_addr().expect("AS address"));
    let mcp_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake MCP");
    let resource = format!("http://{}", mcp_listener.local_addr().expect("MCP address"));
    let mcp_url = format!("{resource}/mcp");

    let as_metadata = json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/authorize"),
        "token_endpoint": format!("{issuer}/token"),
        "registration_endpoint": format!("{issuer}/register"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["client_secret_post", "none"],
    });
    let token_route = if slow_refresh {
        post(slow_token)
    } else {
        post(token)
    };
    let as_router = Router::new()
        .route(
            "/.well-known/oauth-authorization-server",
            get(move || async move { axum::Json(as_metadata) }),
        )
        .route("/token", token_route)
        .route("/register", post(register))
        .with_state(log.clone());

    let prm = json!({ "resource": mcp_url, "authorization_servers": [issuer] });
    let prm_route = get(move || async move { axum::Json(prm) });
    let metadata = format!("{resource}/.well-known/oauth-protected-resource/mcp");
    let mcp_router = Router::new()
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            prm_route.clone(),
        )
        .route("/.well-known/oauth-protected-resource", prm_route)
        .route("/mcp", post(mcp))
        .with_state((log.clone(), metadata));

    tokio::spawn(axum::serve(as_listener, as_router).into_future());
    tokio::spawn(axum::serve(mcp_listener, mcp_router).into_future());
    Fake {
        issuer,
        mcp_url,
        log,
    }
}

struct Who {
    id: Uuid,
    cookie: String,
    csrf: String,
}

async fn who(state: &AppState, platform_admin: bool) -> Who {
    let access = Access {
        platform_admin,
        memberships: vec![],
    };
    let (subject, cookie, csrf) = login_with(state, &access, time::Duration::hours(1)).await;
    let id = sqlx::query_scalar("SELECT id FROM app_user WHERE subject = $1")
        .bind(subject)
        .fetch_one(&state.pool)
        .await
        .expect("user id");
    Who { id, cookie, csrf }
}

/// A stored OAuth source at `url`, loaded into the registry.
async fn source(state: &AppState, url: &str) -> String {
    let id = format!("o-{}", &Uuid::new_v4().simple().to_string()[..12]);
    let mut conn = state.pool.acquire().await.expect("connection");
    let server = mcp_servers::NewServer {
        id: &id,
        name: "Grafana",
        url,
        enabled: true,
        allowed_tools: None,
        fan_out: None,
        headers: None,
        oauth: true,
    };
    assert!(
        mcp_servers::insert(&mut conn, &server, Uuid::new_v4())
            .await
            .expect("insert source")
    );
    drop(conn);
    basile_server::mcp_reload::reload(state)
        .await
        .expect("reload");
    id
}

async fn send(
    state: &AppState,
    who: &Who,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> Response {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("cookie", &who.cookie)
        .header("x-csrf-token", &who.csrf)
        .header("content-type", "application/json")
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .expect("request");
    request(state.clone(), req).await
}

/// Start a connect and return the authorization URL's query.
async fn start(state: &AppState, who: &Who, source: &str, owner: &str) -> HashMap<String, String> {
    let response = send(
        state,
        who,
        "POST",
        &format!("/api/mcp-servers/{source}/oauth/start"),
        Some(json!({ "owner": owner, "return_to": "/sources" })),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let url = reqwest::Url::parse(body["authorization_url"].as_str().expect("url")).expect("url");
    url.query_pairs().into_owned().collect()
}

/// Play the browser: approve at the authorization server and follow its redirect to the callback
/// on `callback_state`. Returns the callback's status and `Location`.
async fn approve(
    callback_state: &AppState,
    who: &Who,
    fake: &Fake,
    query: &HashMap<String, String>,
) -> (StatusCode, String) {
    let code = format!("code-{}", Uuid::new_v4().simple());
    fake.log
        .lock()
        .expect("log")
        .challenges
        .insert(code.clone(), query["code_challenge"].clone());
    let callback = serde_urlencoded::to_string([
        ("code", code.as_str()),
        ("state", query["state"].as_str()),
        ("iss", fake.issuer.as_str()),
    ])
    .expect("query");
    let response = send(
        callback_state,
        who,
        "GET",
        &format!("/api/mcp-oauth/callback?{callback}"),
        None,
    )
    .await;
    let location = response
        .headers()
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    (response.status(), location)
}

async fn token_row(
    state: &AppState,
    source: &str,
    user: Option<Uuid>,
) -> Option<(Option<Uuid>, bool)> {
    sqlx::query_as(
        "SELECT connected_by, needs_reconnect FROM mcp_oauth_token \
         WHERE source_id = $1 AND user_id IS NOT DISTINCT FROM $2",
    )
    .bind(source)
    .bind(user)
    .fetch_optional(&state.pool)
    .await
    .expect("token row")
}

fn server(state: &AppState, source: &str) -> basile_connectors::mcp::McpServer {
    state
        .mcp
        .snapshot()
        .iter()
        .find(|s| s.id == source)
        .expect("source loaded")
        .clone()
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs()
}

/// Store credentials as rmcp writes them; `age` is how long ago they were received.
async fn save_credentials(
    state: &AppState,
    source: &str,
    user: Option<Uuid>,
    access: &str,
    refresh: &str,
    age: u64,
) {
    let credentials = json!({
        "client_id": "client-1",
        "token_response": {
            "access_token": access,
            "token_type": "bearer",
            "expires_in": 60,
            "refresh_token": refresh,
        },
        "granted_scopes": [],
        "token_received_at": now_secs() - age,
    });
    let mut conn = state.pool.acquire().await.expect("connection");
    mcp_oauth::save_token(
        &mut conn,
        state.config.secrets.as_ref().expect("secrets"),
        source,
        user,
        &credentials.to_string(),
        None,
    )
    .await
    .expect("save token");
}

fn state_hash(state: &str) -> String {
    format!("{:x}", Sha256::digest(state.as_bytes()))
}

/// Record a pending connect directly, as `start` would, for tests that stop before the exchange.
async fn pending(state: &AppState, source: &str, started_by: Uuid) -> String {
    let raw_state = format!("st-{}", Uuid::new_v4().simple());
    let mut conn = state.pool.acquire().await.expect("connection");
    mcp_oauth::insert_state(
        &mut conn,
        state.config.secrets.as_ref().expect("secrets"),
        &state_hash(&raw_state),
        &PendingConnect {
            source_id: source.to_string(),
            owner: None,
            started_by,
            pkce: "{}".to_string(),
            return_to: "/sources".to_string(),
        },
    )
    .await
    .expect("insert state");
    raw_state
}

async fn denied_callback(state: &AppState, who: &Who, raw_state: &str) -> StatusCode {
    let query = serde_urlencoded::to_string([("state", raw_state), ("error", "access_denied")])
        .expect("query");
    send(
        state,
        who,
        "GET",
        &format!("/api/mcp-oauth/callback?{query}"),
        None,
    )
    .await
    .status()
}

#[tokio::test]
async fn connect_discovers_registers_and_exchanges_with_pkce_s256() {
    let fake = fake(false).await;
    let state = state().await;
    let admin = who(&state, true).await;
    let source = source(&state, &fake.mcp_url).await;

    let query = start(&state, &admin, &source, "source").await;
    assert_eq!(query["code_challenge_method"], "S256");
    assert_eq!(
        query["redirect_uri"],
        "http://localhost/api/mcp-oauth/callback"
    );
    assert_eq!(query["client_id"], "client-1");
    let (status, location) = approve(&state, &admin, &fake, &query).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location, "/sources?oauth=connected");
    assert_eq!(
        token_row(&state, &source, None).await,
        Some((Some(admin.id), false))
    );

    // The stored registration is reused: a second connect registers no new client.
    let query = start(&state, &admin, &source, "me").await;
    assert_eq!(query["client_id"], "client-1");
    let (_, location) = approve(&state, &admin, &fake, &query).await;
    assert_eq!(location, "/sources?oauth=connected");
    assert_eq!(fake.log.lock().expect("log").registrations, 1);

    let tools = server(&state, &source)
        .list_tools()
        .await
        .expect("tools with the connected token");
    assert_eq!(tools.len(), 1);
}

#[tokio::test]
async fn csrf_state_is_single_use() {
    let state = state().await;
    let admin = who(&state, true).await;
    let source = source(&state, "http://127.0.0.1:9/mcp").await;
    let raw_state = pending(&state, &source, admin.id).await;

    assert_eq!(
        denied_callback(&state, &admin, &raw_state).await,
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        denied_callback(&state, &admin, &raw_state).await,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn csrf_state_expires_after_ten_minutes() {
    let state = state().await;
    let admin = who(&state, true).await;
    let source = source(&state, "http://127.0.0.1:9/mcp").await;
    let raw_state = pending(&state, &source, admin.id).await;
    sqlx::query(
        "UPDATE mcp_oauth_state SET created_at = now() - interval '11 minutes' \
         WHERE state_hash = $1",
    )
    .bind(state_hash(&raw_state))
    .execute(&state.pool)
    .await
    .expect("backdate");

    assert_eq!(
        denied_callback(&state, &admin, &raw_state).await,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn csrf_state_of_another_user_is_refused_and_plants_no_token() {
    let fake = fake(false).await;
    let state = state().await;
    let attacker = who(&state, true).await;
    let victim = who(&state, true).await;
    let source = source(&state, &fake.mcp_url).await;

    // The attacker starts a connect and lures the victim onto the callback link.
    let query = start(&state, &attacker, &source, "me").await;
    let (status, _) = approve(&state, &victim, &fake, &query).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(token_row(&state, &source, Some(victim.id)).await, None);
    assert_eq!(token_row(&state, &source, Some(attacker.id)).await, None);
}

#[tokio::test]
async fn callback_on_a_second_replica_completes_from_the_database() {
    let fake = fake(false).await;
    let first = state().await;
    let second = common::state().await;
    let admin = who(&first, true).await;
    let source = source(&first, &fake.mcp_url).await;

    let query = start(&first, &admin, &source, "source").await;
    let (status, location) = approve(&second, &admin, &fake, &query).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location, "/sources?oauth=connected");
    assert!(token_row(&first, &source, None).await.is_some());
}

#[tokio::test]
async fn open_redirect_return_to_with_a_scheme_or_host_is_refused() {
    let state = state().await;
    let admin = who(&state, true).await;
    let source = source(&state, "http://127.0.0.1:9/mcp").await;

    for return_to in [
        "https://evil.example/",
        "//evil.example/sources",
        "/\\evil.example",
        "evil.example/sources",
    ] {
        let response = send(
            &state,
            &admin,
            "POST",
            &format!("/api/mcp-servers/{source}/oauth/start"),
            Some(json!({ "owner": "source", "return_to": return_to })),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{return_to}");
    }
    let pending: i64 =
        sqlx::query_scalar("SELECT count(*) FROM mcp_oauth_state WHERE source_id = $1")
            .bind(&source)
            .fetch_one(&state.pool)
            .await
            .expect("count");
    assert_eq!(pending, 0);
}

#[tokio::test]
async fn concurrent_refreshes_spend_a_rotating_refresh_token_once() {
    let fake = fake(true).await;
    let first = state().await;
    let second = common::state().await;
    let source = source(&first, &fake.mcp_url).await;
    basile_server::mcp_reload::reload(&second)
        .await
        .expect("reload");
    fake.log
        .lock()
        .expect("log")
        .live_refresh
        .insert("rt-first".to_string());
    save_credentials(&first, &source, None, "at-expired", "rt-first", 3600).await;

    // Two replicas, each with its own session, find the token expired at the same time.
    let (on_first, on_second) = (server(&first, &source), server(&second, &source));
    let (a, b) = tokio::join!(on_first.list_tools(), on_second.list_tools());
    a.expect("first replica refreshed");
    b.expect("second replica refreshed");
    assert_eq!(token_row(&first, &source, None).await, Some((None, false)));
    let log = fake.log.lock().expect("log");
    assert_eq!(log.invalid_grants, 0, "refreshes: {:?}", log.refreshes);
    assert_eq!(log.refreshes.iter().filter(|r| *r == "rt-first").count(), 1);
}

#[tokio::test]
async fn a_rejected_refresh_sets_needs_reconnect() {
    let fake = fake(false).await;
    let state = state().await;
    let admin = who(&state, true).await;
    let source = source(&state, &fake.mcp_url).await;
    save_credentials(&state, &source, None, "at-expired", "rt-revoked", 3600).await;

    assert!(server(&state, &source).list_tools().await.is_err());
    assert_eq!(fake.log.lock().expect("log").invalid_grants, 1);
    assert_eq!(token_row(&state, &source, None).await, Some((None, true)));

    let statuses = body_json(send(&state, &admin, "GET", "/api/mcp-oauth", None).await).await;
    let row = statuses
        .as_array()
        .expect("list")
        .iter()
        .find(|row| row["source_id"] == source.as_str())
        .expect("status of the source");
    assert_eq!(row["needs_reconnect"], true);
}

/// A team that may read `source`'s `search` tool.
async fn team_with(state: &AppState, source: &str) -> Uuid {
    let mut conn = state.pool.acquire().await.expect("connection");
    let team = teams::create(&mut conn, &format!("t{}", Uuid::new_v4().simple()))
        .await
        .expect("team")
        .id
        .0;
    tool_policy::sync_catalog(&mut conn, source, &[("search".into(), ToolCategory::Read)])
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
    tool_policy::set_layer(&mut conn, None, source, &layer)
        .await
        .expect("ceiling");
    tool_policy::set_layer(&mut conn, Some(team), source, &layer)
        .await
        .expect("team layer");
    team
}

fn trust(fake: &Fake, tokens: &[&str]) {
    let mut log = fake.log.lock().expect("log");
    log.live_access
        .extend(tokens.iter().map(|t| (*t).to_string()));
}

fn bearers_since(fake: &Fake, from: usize) -> Vec<String> {
    fake.log.lock().expect("log").mcp_bearers[from..].to_vec()
}

fn bearer_count(fake: &Fake) -> usize {
    fake.log.lock().expect("log").mcp_bearers.len()
}

#[tokio::test]
async fn delegated_rights_a_user_run_prefers_the_user_token_and_an_alert_run_never_uses_one() {
    let fake = fake(false).await;
    let state = state().await;
    let alice = who(&state, false).await;
    let bob = who(&state, false).await;
    let source = source(&state, &fake.mcp_url).await;
    let team = team_with(&state, &source).await;
    trust(&fake, &["at-shared", "at-alice"]);
    save_credentials(&state, &source, None, "at-shared", "rt-shared", 0).await;
    save_credentials(&state, &source, Some(alice.id), "at-alice", "rt-alice", 0).await;
    let connectors = [source.clone()];
    let p = state.precinct();

    let from = bearer_count(&fake);
    let tools = snapshot_toolset(&p, team, &connectors, Some(alice.id))
        .await
        .expect("toolset");
    assert_eq!(tools.len(), 1);
    assert!(bearers_since(&fake, from).iter().all(|b| b == "at-alice"));

    // An alert run has no requester; Bob has no token of his own: both use the shared one.
    for requester in [None, Some(bob.id)] {
        let from = bearer_count(&fake);
        let tools = snapshot_toolset(&p, team, &connectors, requester)
            .await
            .expect("toolset");
        assert_eq!(tools.len(), 1);
        let sent = bearers_since(&fake, from);
        assert!(!sent.is_empty());
        assert!(sent.iter().all(|b| b == "at-shared"), "{sent:?}");
    }
}

#[tokio::test]
async fn delegated_rights_without_a_usable_token_the_source_is_left_out() {
    let fake = fake(false).await;
    let state = state().await;
    let alice = who(&state, false).await;
    let source = source(&state, &fake.mcp_url).await;
    let team = team_with(&state, &source).await;
    trust(&fake, &["at-alice"]);
    save_credentials(&state, &source, Some(alice.id), "at-alice", "rt-alice", 0).await;
    let connectors = [source.clone()];
    let p = state.precinct();

    // An alert run must not borrow Alice's token for want of a shared one.
    let tools = snapshot_toolset(&p, team, &connectors, None)
        .await
        .expect("toolset");
    assert!(tools.is_empty());
    assert!(
        !fake
            .log
            .lock()
            .expect("log")
            .mcp_bearers
            .contains(&"at-alice".to_string())
    );

    let tools = snapshot_toolset(&p, team, &connectors, Some(alice.id))
        .await
        .expect("toolset");
    assert_eq!(tools.len(), 1);
}

#[tokio::test]
async fn token_theft_credentials_never_leave_through_the_api_the_audit_or_another_host() {
    let fake = fake(false).await;
    let state = state().await;
    let admin = who(&state, true).await;
    let source = source(&state, &fake.mcp_url).await;

    let query = start(&state, &admin, &source, "source").await;
    let (_, location) = approve(&state, &admin, &fake, &query).await;
    assert_eq!(location, "/sources?oauth=connected");
    server(&state, &source)
        .list_tools()
        .await
        .expect("tools with the connected token");

    let (secrets, access): (Vec<String>, Vec<String>) = {
        let log = fake.log.lock().expect("log");
        let mut secrets = log.issued.clone();
        secrets.extend(log.client_secrets.clone());
        let access = log
            .issued
            .iter()
            .filter(|t| t.starts_with("at-"))
            .cloned()
            .collect();
        (secrets, access)
    };
    assert!(!secrets.is_empty());

    let statuses = body_text(send(&state, &admin, "GET", "/api/mcp-oauth", None).await).await;
    let servers = body_text(send(&state, &admin, "GET", "/api/mcp-servers", None).await).await;
    let audit: Vec<String> = sqlx::query_scalar(
        "SELECT details::text || actor || actor_name || target FROM audit_event WHERE target = $1",
    )
    .bind(&source)
    .fetch_all(&state.pool)
    .await
    .expect("audit rows");
    assert!(!audit.is_empty(), "the connect is audited");
    for secret in &secrets {
        assert!(!statuses.contains(secret.as_str()));
        assert!(!servers.contains(secret.as_str()));
        assert!(audit.iter().all(|row| !row.contains(secret.as_str())));
    }

    let log = fake.log.lock().expect("log");
    assert!(access.iter().any(|t| log.mcp_bearers.contains(t)));
    assert!(
        log.as_authorizations
            .iter()
            .all(|h| access.iter().all(|t| !h.contains(t.as_str()))),
        "an access token reached the authorization server"
    );
}

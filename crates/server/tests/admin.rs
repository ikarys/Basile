mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use basile_domain::{Access, Membership, TeamRole};
use basile_server::AppState;
use basile_store::{local_accounts, teams};
use common::*;
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;

const HOUR: time::Duration = time::Duration::hours(1);

struct Session {
    subject: String,
    cookie: String,
    csrf: String,
}

async fn session(state: &AppState, access: &Access) -> Session {
    let (subject, cookie, csrf) = login_with(state, access, HOUR).await;
    Session {
        subject,
        cookie,
        csrf,
    }
}

async fn admin(state: &AppState) -> Session {
    session(
        state,
        &Access {
            platform_admin: true,
            memberships: vec![],
        },
    )
    .await
}

fn member_of(team_id: Uuid, role: TeamRole) -> Access {
    Access {
        platform_admin: false,
        memberships: vec![Membership { team_id, role }],
    }
}

fn call(method: &str, path: &str, s: &Session, body: Option<Value>) -> Request<Body> {
    json_request(method, path, &s.cookie, Some(&s.csrf), body)
}

fn json_request(
    method: &str,
    path: &str,
    cookie: &str,
    csrf: Option<&str>,
    body: Option<Value>,
) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("cookie", cookie)
        .header("content-type", "application/json");
    if let Some(csrf) = csrf {
        builder = builder.header("x-csrf-token", csrf);
    }
    builder
        .body(Body::from(body.unwrap_or(Value::Null).to_string()))
        .expect("request")
}

async fn send(state: &AppState, req: Request<Body>) -> (StatusCode, Value) {
    let response = request(state.clone(), req).await;
    let status = response.status();
    let text = body_text(response).await;
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

fn unique(prefix: &str) -> String {
    format!("{prefix}{}", Uuid::new_v4().simple())
}

async fn new_team(state: &AppState, admin: &Session) -> Uuid {
    let (status, body) = send(
        state,
        call(
            "POST",
            "/api/teams",
            admin,
            Some(json!({ "name": unique("t") })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    body["id"].as_str().expect("id").parse().expect("uuid")
}

async fn user_id(state: &AppState, subject: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM app_user WHERE subject = $1")
        .bind(subject)
        .fetch_one(&state.pool)
        .await
        .expect("user")
}

async fn audit_count(state: &AppState, actor: &str, action: &str, outcome: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM audit_event WHERE actor = $1 AND action = $2 AND outcome::text = $3",
    )
    .bind(actor)
    .bind(action)
    .bind(outcome)
    .fetch_one(&state.pool)
    .await
    .expect("audit count")
}

async fn local_state() -> AppState {
    state_with(
        |config| {
            config.auth_sources.local = true;
            config.client_ip_header = Some("x-forwarded-for".to_string());
        },
        |_| {},
    )
    .await
}

fn token_of(url: &str) -> String {
    url.split_once("/set-password#token=")
        .expect("link shape")
        .1
        .to_string()
}

async fn set_password(state: &AppState, token: &str) -> StatusCode {
    let ip = format!("10.{}.{}.{}", rand_byte(), rand_byte(), rand_byte());
    let req = Request::builder()
        .method("POST")
        .uri("/auth/local/set-password")
        .header("content-type", "application/json")
        .header("x-forwarded-for", ip)
        .body(Body::from(
            json!({ "token": token, "password": "correct horse battery" }).to_string(),
        ))
        .expect("request");
    send(state, req).await.0
}

fn rand_byte() -> u8 {
    Uuid::new_v4().as_bytes()[0]
}

#[tokio::test]
async fn teams_crud_as_platform_admin() {
    let state = state().await;
    let admin = admin(&state).await;
    let team = new_team(&state, &admin).await;
    let path = format!("/api/teams/{team}");

    let (_, list) = send(&state, get_with_cookie("/api/teams", &admin.cookie)).await;
    assert!(
        list.as_array()
            .expect("array")
            .iter()
            .any(|t| t["id"] == team.to_string())
    );

    let groups = json!([{ "group": "sre", "role": "operator" }]);
    let (status, _) = send(
        &state,
        call(
            "PUT",
            &format!("{path}/groups"),
            &admin,
            Some(groups.clone()),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, got) = send(
        &state,
        get_with_cookie(&format!("{path}/groups"), &admin.cookie),
    )
    .await;
    assert_eq!(got, groups);

    let member = user_id(&state, &session(&state, &Access::default()).await.subject).await;
    let members = json!([{ "user_id": member, "role": "viewer" }]);
    let (status, _) = send(
        &state,
        call(
            "PUT",
            &format!("{path}/members"),
            &admin,
            Some(members.clone()),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, got) = send(
        &state,
        get_with_cookie(&format!("{path}/members"), &admin.cookie),
    )
    .await;
    assert_eq!(got, members);

    let (_, list) = send(&state, get_with_cookie("/api/teams", &admin.cookie)).await;
    let summary = list
        .as_array()
        .expect("array")
        .iter()
        .find(|t| t["id"] == team.to_string())
        .expect("team listed");
    assert_eq!(summary["members"], 1);
    assert_eq!(summary["groups"], 1);
    assert_eq!(summary["sources"], 0);

    let (status, _) = send(&state, call("DELETE", &path, &admin, None)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = send(
        &state,
        get_with_cookie(&format!("{path}/members"), &admin.cookie),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    for action in [
        "team.create",
        "team.groups_set",
        "team.members_set",
        "team.delete",
    ] {
        assert!(
            audit_count(&state, &admin.subject, action, "ok").await >= 1,
            "{action}"
        );
    }
}

#[tokio::test]
async fn team_list_is_scoped_for_non_admins() {
    let state = state().await;
    let admin = admin(&state).await;
    let (mine, other) = (
        new_team(&state, &admin).await,
        new_team(&state, &admin).await,
    );
    let viewer = session(&state, &member_of(mine, TeamRole::Viewer)).await;
    let (status, list) = send(&state, get_with_cookie("/api/teams", &viewer.cookie)).await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = list
        .as_array()
        .expect("array")
        .iter()
        .map(|t| t["id"].as_str().expect("id"))
        .collect();
    assert_eq!(ids, vec![mine.to_string()]);
    assert!(!ids.contains(&other.to_string().as_str()));
}

#[tokio::test]
async fn operator_cannot_create_team() {
    let state = state().await;
    let operator = session(&state, &member_of(Uuid::new_v4(), TeamRole::Operator)).await;
    let (status, body) = send(
        &state,
        call(
            "POST",
            "/api/teams",
            &operator,
            Some(json!({ "name": unique("x") })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body, json!({ "error": "forbidden" }));
    assert_eq!(
        audit_count(&state, &operator.subject, "access.denied", "denied").await,
        1
    );
}

/// Local sign-in on and one source in the registry; the URL is never called.
async fn setup_state() -> (AppState, String) {
    let id = unique("s");
    let servers = basile_connectors::mcp::from_yaml(
        &format!("servers:\n  - id: {id}\n    name: Fake\n    url: http://127.0.0.1:9/mcp\n"),
        |_| None,
    )
    .expect("servers");
    let state = state_with(
        |config| config.auth_sources.local = true,
        |state| state.mcp = std::sync::Arc::new(basile_connectors::mcp::Registry::new(servers)),
    )
    .await;
    (state, id)
}

async fn policy(state: &AppState, admin: &Session, source: &str, team: Option<Uuid>) -> Value {
    let query = team.map(|t| format!("?team={t}")).unwrap_or_default();
    let path = format!("/api/mcp/{source}/policy{query}");
    send(state, get_with_cookie(&path, &admin.cookie)).await.1
}

async fn team_listed(state: &AppState, admin: &Session, name: &str) -> bool {
    let (_, list) = send(state, get_with_cookie("/api/teams", &admin.cookie)).await;
    list.as_array()
        .expect("array")
        .iter()
        .any(|t| t["name"] == name)
}

async fn accounts_text(state: &AppState, admin: &Session) -> String {
    body_text(
        request(
            state.clone(),
            get_with_cookie("/api/accounts", &admin.cookie),
        )
        .await,
    )
    .await
}

#[tokio::test]
async fn a_team_is_created_with_its_people_and_sources_in_one_call() {
    let (state, source) = setup_state().await;
    let admin = admin(&state).await;
    let existing = user_id(&state, &session(&state, &Access::default()).await.subject).await;
    let username = unique("u");
    let (status, body) = send(
        &state,
        call(
            "POST",
            "/api/teams",
            &admin,
            Some(json!({
                "name": unique("t"),
                "members": [{ "user_id": existing, "role": "viewer" }],
                "accounts": [{ "username": username, "name": "New User", "role": "operator" }],
                "sources": [source],
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let team: Uuid = body["id"].as_str().expect("id").parse().expect("uuid");
    let links = body["links"].as_array().expect("links");
    assert_eq!(links.len(), 1);
    assert_eq!(links[0]["username"], username);
    let url = links[0]["set_password_url"].as_str().expect("url");
    assert!(url.starts_with("http://localhost/set-password#token="));
    let token = token_of(url);

    let created = user_id(&state, &format!("local:{username}")).await;
    let (_, members) = send(
        &state,
        get_with_cookie(&format!("/api/teams/{team}/members"), &admin.cookie),
    )
    .await;
    let members = members.as_array().expect("members");
    assert_eq!(members.len(), 2);
    assert!(members.contains(&json!({ "user_id": existing, "role": "viewer" })));
    assert!(members.contains(&json!({ "user_id": created, "role": "operator" })));

    assert_eq!(
        policy(&state, &admin, &source, Some(team)).await,
        json!({
            "switches": { "read": true, "write": false, "destructive": false },
            "overrides": {},
        })
    );
    let ceiling = policy(&state, &admin, &source, None).await;
    assert_eq!(ceiling["switches"]["read"], true);
    assert_eq!(ceiling["switches"]["write"], false);
    assert_eq!(ceiling["switches"]["destructive"], false);

    let leaked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_event WHERE actor = $1 AND (target || details::text) LIKE '%' || $2 || '%'",
    )
    .bind(&admin.subject)
    .bind(&token)
    .fetch_one(&state.pool)
    .await
    .expect("leak count");
    assert_eq!(leaked, 0);
    assert_eq!(set_password(&state, &token).await, StatusCode::NO_CONTENT);

    for (action, count) in [
        ("team.create", 1),
        ("account.create", 1),
        ("team.members_set", 1),
        ("tool.policy_set", 2),
    ] {
        assert_eq!(
            audit_count(&state, &admin.subject, action, "ok").await,
            count,
            "{action}"
        );
    }
}

#[tokio::test]
async fn a_failing_part_creates_nothing() {
    let (state, source) = setup_state().await;
    let admin = admin(&state).await;
    let taken = unique("u");
    let (status, _) = send(
        &state,
        call(
            "POST",
            "/api/accounts",
            &admin,
            Some(json!({ "username": taken, "name": "Taken" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let fresh = |fresh: &str| json!({ "username": fresh, "name": "Fresh", "role": "viewer" });
    let cases = [
        (
            StatusCode::CONFLICT,
            "username_taken",
            Box::new(
                |f: &str| json!({ "accounts": [fresh(f), { "username": taken, "name": "Dup", "role": "viewer" }] }),
            ) as Box<dyn Fn(&str) -> Value>,
        ),
        (
            StatusCode::BAD_REQUEST,
            "invalid_input",
            Box::new(|f: &str| json!({ "accounts": [fresh(f)], "sources": ["nope"] })),
        ),
        (
            StatusCode::BAD_REQUEST,
            "invalid_input",
            Box::new(|f: &str| {
                json!({
                    "accounts": [fresh(f)],
                    "sources": [source],
                    "members": [{ "user_id": Uuid::new_v4(), "role": "viewer" }],
                })
            }),
        ),
    ];
    for (expected, error, extra) in cases {
        let name = unique("t");
        let username = unique("u");
        let mut body = extra(&username);
        body["name"] = json!(name);
        let (status, got) = send(&state, call("POST", "/api/teams", &admin, Some(body))).await;
        assert_eq!(status, expected);
        assert_eq!(got, json!({ "error": error }));
        assert!(!team_listed(&state, &admin, &name).await);
        assert!(!accounts_text(&state, &admin).await.contains(&username));
    }
}

#[tokio::test]
async fn sharing_at_creation_keeps_the_rest_of_the_ceiling() {
    let (state, source) = setup_state().await;
    let admin = admin(&state).await;
    let (status, _) = send(
        &state,
        call(
            "PUT",
            &format!("/api/mcp/{source}/policy"),
            &admin,
            Some(json!({
                "team_id": null,
                "switches": { "read": false, "write": true, "destructive": false },
                "overrides": {},
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = send(
        &state,
        call(
            "POST",
            "/api/teams",
            &admin,
            Some(json!({ "name": unique("t"), "sources": [source] })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let team: Uuid = body["id"].as_str().expect("id").parse().expect("uuid");
    let ceiling = policy(&state, &admin, &source, None).await;
    assert_eq!(
        ceiling["switches"],
        json!({ "read": true, "write": true, "destructive": false })
    );
    let layer = policy(&state, &admin, &source, Some(team)).await;
    assert_eq!(
        layer["switches"],
        json!({ "read": true, "write": false, "destructive": false })
    );
}

#[tokio::test]
async fn only_a_platform_admin_creates_a_team_with_people() {
    let (state, source) = setup_state().await;
    let operator = session(&state, &member_of(Uuid::new_v4(), TeamRole::Operator)).await;
    let username = unique("u");
    let (status, _) = send(
        &state,
        call(
            "POST",
            "/api/teams",
            &operator,
            Some(json!({
                "name": unique("t"),
                "accounts": [{ "username": username, "name": "New", "role": "viewer" }],
                "sources": [source],
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let admin = admin(&state).await;
    assert!(!accounts_text(&state, &admin).await.contains(&username));
}

#[tokio::test]
async fn accounts_at_team_creation_need_local_sign_in() {
    let state = state().await;
    let admin = admin(&state).await;
    let name = unique("t");
    let (status, body) = send(
        &state,
        call(
            "POST",
            "/api/teams",
            &admin,
            Some(json!({
                "name": name,
                "accounts": [{ "username": unique("u"), "name": "New", "role": "viewer" }],
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body, json!({ "error": "local_auth_disabled" }));
    assert!(!team_listed(&state, &admin, &name).await);
}

#[tokio::test]
async fn team_admin_cannot_touch_other_team() {
    let state = state().await;
    let admin = admin(&state).await;
    let (a, b) = (
        new_team(&state, &admin).await,
        new_team(&state, &admin).await,
    );
    let team_admin = session(&state, &member_of(a, TeamRole::TeamAdmin)).await;
    for path in [
        format!("/api/teams/{b}/members"),
        format!("/api/teams/{b}/groups"),
        format!("/api/teams/{a}/members"),
    ] {
        let (status, _) = send(&state, get_with_cookie(&path, &team_admin.cookie)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }
    let (status, _) = send(
        &state,
        call("DELETE", &format!("/api/teams/{b}"), &team_admin, None),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(audit_count(&state, &team_admin.subject, "access.denied", "denied").await >= 1);
    let mut conn = state.pool.acquire().await.expect("conn");
    assert!(
        teams::list(&mut conn)
            .await
            .expect("list")
            .iter()
            .any(|t| t.id.0 == b)
    );
}

#[tokio::test]
async fn platform_routes_refuse_non_admins_and_missing_csrf() {
    let state = state().await;
    let admin = admin(&state).await;
    let team = new_team(&state, &admin).await;
    let user = session(&state, &member_of(team, TeamRole::TeamAdmin)).await;
    let id = Uuid::new_v4();
    let routes: Vec<(&str, String, Value)> = vec![
        ("POST", "/api/teams".into(), json!({ "name": "x" })),
        ("DELETE", format!("/api/teams/{team}"), Value::Null),
        ("PUT", format!("/api/teams/{team}/groups"), json!([])),
        ("PUT", format!("/api/teams/{team}/members"), json!([])),
        (
            "POST",
            "/api/accounts".into(),
            json!({ "username": "abcd", "name": "N", "email": null }),
        ),
        (
            "POST",
            format!("/api/accounts/{id}/reset-link"),
            Value::Null,
        ),
        ("DELETE", format!("/api/accounts/{id}"), Value::Null),
    ];
    for (method, path, body) in &routes {
        let (status, _) = send(&state, call(method, path, &user, Some(body.clone()))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path} non-admin");
        let no_csrf = json_request(method, path, &admin.cookie, None, Some(body.clone()));
        assert_eq!(
            send(&state, no_csrf).await.0,
            StatusCode::FORBIDDEN,
            "{method} {path} csrf"
        );
        let bad_csrf = json_request(
            method,
            path,
            &admin.cookie,
            Some("wrong"),
            Some(body.clone()),
        );
        assert_eq!(
            send(&state, bad_csrf).await.0,
            StatusCode::FORBIDDEN,
            "{method} {path} bad csrf"
        );
    }
    for path in [
        "/api/accounts".to_string(),
        format!("/api/teams/{team}/members"),
    ] {
        let (status, _) = send(&state, get_with_cookie(&path, &user.cookie)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }
    let mut conn = state.pool.acquire().await.expect("conn");
    assert!(
        teams::list(&mut conn)
            .await
            .expect("list")
            .iter()
            .any(|t| t.id.0 == team),
        "team survived"
    );
}

#[tokio::test]
async fn create_account_returns_link_once() {
    let state = local_state().await;
    let admin = admin(&state).await;
    let username = unique("u");
    let (status, body) = send(
        &state,
        call(
            "POST",
            "/api/accounts",
            &admin,
            Some(json!({ "username": username, "name": "New User", "email": null })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let url = body["set_password_url"].as_str().expect("url");
    assert!(
        url.starts_with("http://localhost/set-password#token="),
        "{url}"
    );
    let token = token_of(url);

    let response = request(
        state.clone(),
        get_with_cookie("/api/accounts", &admin.cookie),
    )
    .await;
    let text = body_text(response).await;
    assert!(text.contains(&username));
    assert!(!text.contains(&token));

    let audit_rows: Vec<String> = sqlx::query_scalar(
        "SELECT target || details::text FROM audit_event WHERE actor = $1 AND action = 'account.create'",
    )
    .bind(&admin.subject)
    .fetch_all(&state.pool)
    .await
    .expect("audit");
    assert_eq!(audit_rows.len(), 1);
    assert!(!audit_rows[0].contains(&token));

    assert_eq!(set_password(&state, &token).await, StatusCode::NO_CONTENT);
    assert_eq!(
        set_password(&state, &token).await,
        StatusCode::BAD_REQUEST,
        "link is single use"
    );
}

#[tokio::test]
async fn invalid_input_is_rejected() {
    let state = local_state().await;
    let admin = admin(&state).await;
    for username in [
        "a",
        "UPPER",
        "has space",
        "semi;colon",
        &"a".repeat(65),
        "wé",
    ] {
        let (status, body) = send(
            &state,
            call(
                "POST",
                "/api/accounts",
                &admin,
                Some(json!({ "username": username, "name": "N", "email": null })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{username}");
        assert_eq!(body, json!({ "error": "invalid_input" }));
    }
    for name in ["", "   ", &"n".repeat(81), "bad\nname"] {
        let (status, _) = send(
            &state,
            call("POST", "/api/teams", &admin, Some(json!({ "name": name }))),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name:?}");
    }
    let team = new_team(&state, &admin).await;
    let (status, body) = send(
        &state,
        call(
            "PUT",
            &format!("/api/teams/{team}/groups"),
            &admin,
            Some(json!([{ "group": "g", "role": "root" }])),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, json!({ "error": "invalid_input" }));
    let (status, _) = send(
        &state,
        call(
            "PUT",
            &format!("/api/teams/{team}/members"),
            &admin,
            Some(json!([{ "user_id": Uuid::new_v4(), "role": "viewer" }])),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "unknown user");
}

#[tokio::test]
async fn duplicates_are_conflicts_with_a_stable_code() {
    let state = local_state().await;
    let admin = admin(&state).await;
    let username = unique("d");
    let body = json!({ "username": username, "name": "N", "email": null });
    assert_eq!(
        send(
            &state,
            call("POST", "/api/accounts", &admin, Some(body.clone()))
        )
        .await
        .0,
        StatusCode::CREATED
    );
    let (status, err) = send(&state, call("POST", "/api/accounts", &admin, Some(body))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(err, json!({ "error": "already_exists" }));

    let name = unique("t");
    let team = json!({ "name": name });
    assert_eq!(
        send(
            &state,
            call("POST", "/api/teams", &admin, Some(team.clone()))
        )
        .await
        .0,
        StatusCode::CREATED
    );
    let (status, err) = send(&state, call("POST", "/api/teams", &admin, Some(team))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(err, json!({ "error": "already_exists" }));
}

#[tokio::test]
async fn removed_member_loses_the_session() {
    let state = state().await;
    let admin = admin(&state).await;
    let team = new_team(&state, &admin).await;
    let member = session(&state, &member_of(team, TeamRole::Viewer)).await;
    let id = user_id(&state, &member.subject).await;
    let path = format!("/api/teams/{team}/members");
    send(
        &state,
        call(
            "PUT",
            &path,
            &admin,
            Some(json!([{ "user_id": id, "role": "viewer" }])),
        ),
    )
    .await;
    assert_eq!(
        send(&state, get_with_cookie("/api/me", &member.cookie))
            .await
            .0,
        StatusCode::OK
    );

    let (status, _) = send(&state, call("PUT", &path, &admin, Some(json!([])))).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        send(&state, get_with_cookie("/api/me", &member.cookie))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn deleting_a_team_revokes_its_sessions() {
    let state = state().await;
    let admin = admin(&state).await;
    let team = new_team(&state, &admin).await;
    let other = new_team(&state, &admin).await;
    let member = session(&state, &member_of(team, TeamRole::Viewer)).await;
    let bystander = session(&state, &member_of(other, TeamRole::Viewer)).await;

    let (status, _) = send(
        &state,
        call("DELETE", &format!("/api/teams/{team}"), &admin, None),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        send(&state, get_with_cookie("/api/me", &member.cookie))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(&state, get_with_cookie("/api/me", &bystander.cookie))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        send(&state, get_with_cookie("/api/me", &admin.cookie))
            .await
            .0,
        StatusCode::OK
    );
}

async fn account(state: &AppState, admin: &Session) -> (String, Uuid, String) {
    let username = unique("a");
    let (_, body) = send(
        state,
        call(
            "POST",
            "/api/accounts",
            admin,
            Some(json!({ "username": username, "name": "N", "email": null })),
        ),
    )
    .await;
    let id = body["id"].as_str().expect("id").parse().expect("uuid");
    (
        username,
        id,
        token_of(body["set_password_url"].as_str().expect("url")),
    )
}

/// Session for an existing account's user, as a login would create it.
async fn session_for(state: &AppState, user_id: Uuid) -> String {
    let mut conn = state.pool.acquire().await.expect("conn");
    let (token, _) = basile_store::sessions::create(&mut conn, user_id, &Access::default(), HOUR)
        .await
        .expect("session");
    format!("as_session={token}")
}

#[tokio::test]
async fn reset_link_revokes_sessions_and_hides_the_token() {
    let state = local_state().await;
    let admin = admin(&state).await;
    let (username, id, first) = account(&state, &admin).await;
    let old = session_for(&state, id).await;
    assert_eq!(
        send(&state, get_with_cookie("/api/me", &old)).await.0,
        StatusCode::FORBIDDEN,
        "session is live"
    );

    let (status, body) = send(
        &state,
        call(
            "POST",
            &format!("/api/accounts/{id}/reset-link"),
            &admin,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let token = token_of(body["set_password_url"].as_str().expect("url"));
    assert_ne!(token, first);
    assert_eq!(
        send(&state, get_with_cookie("/api/me", &old)).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        set_password(&state, &first).await,
        StatusCode::BAD_REQUEST,
        "old link is dead"
    );

    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT target || details::text FROM audit_event WHERE actor = $1 AND action = 'account.reset_link'",
    )
    .bind(&admin.subject)
    .fetch_all(&state.pool)
    .await
    .expect("audit");
    assert_eq!(rows.len(), 1);
    assert!(rows[0].contains(&username));
    assert!(!rows[0].contains(&token));

    let unknown = send(
        &state,
        call(
            "POST",
            &format!("/api/accounts/{}/reset-link", Uuid::new_v4()),
            &admin,
            None,
        ),
    )
    .await;
    assert_eq!(unknown.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn set_password_clears_failures_and_sessions() {
    let state = local_state().await;
    let admin = admin(&state).await;
    let (username, id, token) = account(&state, &admin).await;
    let key = format!("user:{username}");
    let mut conn = state.pool.acquire().await.expect("conn");
    local_accounts::record_failure(&mut conn, &key)
        .await
        .expect("failure");
    let old = session_for(&state, id).await;

    assert_eq!(set_password(&state, &token).await, StatusCode::NO_CONTENT);
    let left = local_accounts::recent_failures(
        &mut conn,
        &key,
        OffsetDateTime::now_utc() - time::Duration::hours(1),
    )
    .await
    .expect("count");
    assert_eq!(left, 0);
    assert_eq!(
        send(&state, get_with_cookie("/api/me", &old)).await.0,
        StatusCode::UNAUTHORIZED
    );
}

fn login_request(username: &str, password: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/auth/local/login")
        .header("content-type", "application/json")
        .header(
            "x-forwarded-for",
            format!("10.{}.{}.{}", rand_byte(), rand_byte(), rand_byte()),
        )
        .body(Body::from(
            json!({ "username": username, "password": password }).to_string(),
        ))
        .expect("request")
}

#[tokio::test]
async fn reset_link_kills_the_old_password() {
    let state = local_state().await;
    let admin = admin(&state).await;
    // A platform admin account, so a working password gives 204 and a dead one is told apart.
    let username = unique("a");
    let mut conn = state.pool.acquire().await.expect("conn");
    let (user, token) = local_accounts::create(&mut conn, &username, "N", None, true)
        .await
        .expect("create");
    drop(conn);
    let id = user.id.0;
    assert_eq!(set_password(&state, &token).await, StatusCode::NO_CONTENT);
    let (status, _) = send(&state, login_request(&username, "correct horse battery")).await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "password works before the reset"
    );

    send(
        &state,
        call(
            "POST",
            &format!("/api/accounts/{id}/reset-link"),
            &admin,
            None,
        ),
    )
    .await;

    let (status, body) = send(&state, login_request(&username, "correct horse battery")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body, json!({ "error": "invalid_credentials" }));
}

#[tokio::test]
async fn removing_a_group_mapping_revokes_the_team_sessions() {
    let state = state().await;
    let admin = admin(&state).await;
    let team = new_team(&state, &admin).await;
    let member = session(&state, &member_of(team, TeamRole::Viewer)).await;
    let path = format!("/api/teams/{team}/groups");
    let group = |name: &str| json!({ "group": name, "role": "viewer" });

    let (status, _) = send(
        &state,
        call("PUT", &path, &admin, Some(json!([group("a"), group("b")]))),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        send(&state, get_with_cookie("/api/me", &member.cookie))
            .await
            .0,
        StatusCode::OK,
        "adding mappings keeps sessions"
    );

    let (status, _) = send(
        &state,
        call("PUT", &path, &admin, Some(json!([group("a")]))),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        send(&state, get_with_cookie("/api/me", &member.cookie))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn team_admin_cannot_write_other_team_members_or_groups() {
    let state = state().await;
    let admin = admin(&state).await;
    let (a, b) = (
        new_team(&state, &admin).await,
        new_team(&state, &admin).await,
    );
    let other = session(&state, &member_of(b, TeamRole::Viewer)).await;
    let other_id = user_id(&state, &other.subject).await;
    let (status, _) = send(
        &state,
        call(
            "PUT",
            &format!("/api/teams/{b}/members"),
            &admin,
            Some(json!([{ "user_id": other_id, "role": "viewer" }])),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    send(
        &state,
        call(
            "PUT",
            &format!("/api/teams/{b}/groups"),
            &admin,
            Some(json!([{ "group": "g", "role": "viewer" }])),
        ),
    )
    .await;

    let team_admin = session(&state, &member_of(a, TeamRole::TeamAdmin)).await;
    for (path, body) in [
        (format!("/api/teams/{b}/members"), json!([])),
        (format!("/api/teams/{b}/groups"), json!([])),
    ] {
        let (status, _) = send(&state, call("PUT", &path, &team_admin, Some(body))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }

    let mut conn = state.pool.acquire().await.expect("conn");
    assert_eq!(
        teams::members(&mut conn, b).await.expect("members").len(),
        1
    );
    assert_eq!(teams::groups(&mut conn, b).await.expect("groups").len(), 1);
    assert_eq!(
        send(&state, get_with_cookie("/api/me", &other.cookie))
            .await
            .0,
        StatusCode::OK
    );
}

// A link handed out while local sign-in is off could never be used: the set-password route is absent.
#[tokio::test]
async fn account_links_are_refused_when_local_sign_in_is_off() {
    let state = state().await;
    let admin = admin(&state).await;
    let (status, body) = send(
        &state,
        call(
            "POST",
            "/api/accounts",
            &admin,
            Some(json!({ "username": unique("u"), "name": "N", "email": null })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "local_auth_disabled");

    let mut conn = state.pool.acquire().await.expect("conn");
    let (user, _) = local_accounts::create(&mut conn, &unique("u"), "N", None, false)
        .await
        .expect("create");
    drop(conn);
    let path = format!("/api/accounts/{}/reset-link", user.id.0);
    let (status, body) = send(&state, call("POST", &path, &admin, None)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "local_auth_disabled");
}

fn delete_account(id: Uuid, s: &Session) -> Request<Body> {
    call("DELETE", &format!("/api/accounts/{id}"), s, None)
}

#[tokio::test]
async fn deleting_an_account_cancels_the_invitation_and_audits() {
    let state = local_state().await;
    let admin = admin(&state).await;
    let (username, id, token) = account(&state, &admin).await;

    let (status, _) = send(&state, delete_account(id, &admin)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (_, list) = send(&state, call("GET", "/api/accounts", &admin, None)).await;
    assert!(
        !list
            .as_array()
            .expect("list")
            .iter()
            .any(|a| a["username"] == username.as_str())
    );
    assert_eq!(set_password(&state, &token).await, StatusCode::BAD_REQUEST);
    let targets: Vec<String> = sqlx::query_scalar(
        "SELECT target FROM audit_event WHERE actor = $1 AND action = 'account.delete'",
    )
    .bind(&admin.subject)
    .fetch_all(&state.pool)
    .await
    .expect("audit");
    assert_eq!(targets, vec![format!("local:{username}")]);
}

#[tokio::test]
async fn deleting_an_account_kills_its_sessions() {
    let state = local_state().await;
    let admin = admin(&state).await;
    let (_, id, _) = account(&state, &admin).await;
    let cookie = session_for(&state, id).await;
    assert_eq!(
        send(&state, get_with_cookie("/api/me", &cookie)).await.0,
        StatusCode::FORBIDDEN,
        "session is live"
    );

    assert_eq!(
        send(&state, delete_account(id, &admin)).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send(&state, get_with_cookie("/api/me", &cookie)).await.0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn an_admin_cannot_delete_their_own_account() {
    let state = local_state().await;
    let name = unique("self");
    let mut conn = state.pool.acquire().await.expect("conn");
    let (user, _) = local_accounts::create(&mut conn, &name, "Self", None, true)
        .await
        .expect("account");
    let access = Access {
        platform_admin: true,
        memberships: vec![],
    };
    let (token, row) = basile_store::sessions::create(&mut conn, user.id.0, &access, HOUR)
        .await
        .expect("session");
    let me = Session {
        subject: format!("local:{name}"),
        cookie: format!("as_session={token}"),
        csrf: row.csrf_token.to_string(),
    };

    let (status, body) = send(&state, delete_account(user.id.0, &me)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "cannot_delete_self");
    assert!(
        local_accounts::username(&mut conn, user.id.0)
            .await
            .expect("lookup")
            .is_some()
    );
}

#[tokio::test]
async fn account_delete_is_admin_only_and_unknown_ids_are_not_found() {
    let state = local_state().await;
    let admin = admin(&state).await;
    let (_, id, _) = account(&state, &admin).await;
    let team = new_team(&state, &admin).await;
    let user = session(&state, &member_of(team, TeamRole::TeamAdmin)).await;

    assert_eq!(
        send(&state, delete_account(id, &user)).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(&state, delete_account(Uuid::new_v4(), &admin)).await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn an_account_with_cases_is_kept_for_the_history() {
    let state = local_state().await;
    let admin = admin(&state).await;
    let (_, id, _) = account(&state, &admin).await;
    let team = new_team(&state, &admin).await;
    let mut conn = state.pool.acquire().await.expect("conn");
    basile_store::cases::create(
        &mut conn,
        team,
        "why?",
        &[],
        None,
        id,
        json!([]),
        json!({"max_steps": 30}),
        "",
        false,
    )
    .await
    .expect("case");

    let (status, body) = send(&state, delete_account(id, &admin)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "account_has_cases");
}

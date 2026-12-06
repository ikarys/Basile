mod common;

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use basile_connectors::llm::LlmConfig;
use basile_domain::settings::DEFS;
use basile_domain::tools::{Layer, Switches, ToolCategory};
use basile_domain::{Access, Membership, TeamRole};
use basile_server::AppState;
use basile_store::teams;
use common::*;
use serde_json::{Value, json};
use uuid::Uuid;

/// The settings table is global: tests that read or write it run one at a time.
static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Who {
    subject: String,
    cookie: String,
    csrf: String,
}

async fn state(mcp: Vec<basile_connectors::mcp::McpServer>) -> AppState {
    state_with_llm_mcp(
        Some(LlmConfig {
            base_url: "http://127.0.0.1:9/v1".into(),
            api_key: None,
            model: "fake-model".into(),
            max_tokens: 1000,
            timeout: Duration::from_secs(5),
            plan_effort: None,
        }),
        mcp,
    )
    .await
}

async fn who(state: &AppState, access: Access) -> Who {
    let (subject, cookie, csrf) = login_with(state, &access, time::Duration::hours(1)).await;
    Who {
        subject,
        cookie,
        csrf,
    }
}

async fn admin(state: &AppState) -> Who {
    who(
        state,
        Access {
            platform_admin: true,
            memberships: vec![],
        },
    )
    .await
}

async fn team(state: &AppState) -> Uuid {
    let mut conn = state.pool.acquire().await.expect("connection");
    teams::create(&mut conn, &format!("t{}", Uuid::new_v4().simple()))
        .await
        .expect("team")
        .id
        .0
}

async fn send(
    state: &AppState,
    who: &Who,
    method: Method,
    path: &str,
    body: Option<&str>,
) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("cookie", &who.cookie)
        .header("x-csrf-token", &who.csrf)
        .header("content-type", "application/json")
        .body(Body::from(body.unwrap_or_default().to_string()))
        .expect("request");
    let response = request(state.clone(), req).await;
    let status = response.status();
    let text = body_text(response).await;
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

async fn put(state: &AppState, who: &Who, key: &str, body: &str) -> (StatusCode, Value) {
    send(
        state,
        who,
        Method::PUT,
        &format!("/api/platform/settings/{key}"),
        Some(body),
    )
    .await
}

async fn get_all(state: &AppState, who: &Who) -> Vec<Value> {
    let (status, body) = send(state, who, Method::GET, "/api/platform/settings", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body.as_array().expect("array").clone()
}

async fn reset(state: &AppState, who: &Who, key: &str) {
    let (status, body) = put(state, who, key, r#"{"value":null}"#).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}

fn value_of(all: &[Value], key: &str) -> i64 {
    all.iter().find(|s| s["key"] == key).expect("key")["value"]
        .as_i64()
        .expect("value")
}

async fn max_tool_calls(state: &AppState, case_id: &str) -> i64 {
    let case_id: Uuid = case_id.parse().expect("uuid");
    sqlx::query_scalar("SELECT (budget->>'max_tool_calls')::bigint FROM run WHERE case_id = $1")
        .bind(case_id)
        .fetch_one(&state.pool)
        .await
        .expect("budget")
}

#[tokio::test]
async fn admin_lists_settings_with_bounds() {
    let _guard = LOCK.lock().await;
    let state = state(vec![]).await;
    let admin = admin(&state).await;
    let all = get_all(&state, &admin).await;
    assert_eq!(all.len(), DEFS.len());
    let keys: Vec<&str> = all.iter().map(|s| s["key"].as_str().unwrap()).collect();
    assert_eq!(keys, DEFS.map(|d| d.key));
    assert_eq!(
        all[0],
        json!({ "key": "digest_max_chars", "value": 1500, "default": 1500, "min": 500, "max": 4000 })
    );
}

#[tokio::test]
async fn admin_sets_and_resets_a_setting() {
    let _guard = LOCK.lock().await;
    let state = state(vec![]).await;
    let admin = admin(&state).await;
    let (status, _) = put(&state, &admin, "digest_max_chars", r#"{"value":2000}"#).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        value_of(&get_all(&state, &admin).await, "digest_max_chars"),
        2000
    );
    let rows: Vec<(String, Value)> = sqlx::query_as(
        "SELECT target, details FROM audit_event \
         WHERE action = 'platform.setting_updated' AND actor = $1",
    )
    .bind(&admin.subject)
    .fetch_all(&state.pool)
    .await
    .expect("audit");
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].1,
        json!({ "key": "digest_max_chars", "old": null, "new": 2000 })
    );
    reset(&state, &admin, "digest_max_chars").await;
    assert_eq!(
        value_of(&get_all(&state, &admin).await, "digest_max_chars"),
        1500
    );
}

#[tokio::test]
async fn operator_and_viewer_get_403_and_denial_is_audited() {
    let _guard = LOCK.lock().await;
    let state = state(vec![]).await;
    for role in [TeamRole::Operator, TeamRole::Viewer] {
        let team_id = team(&state).await;
        let user = who(
            &state,
            Access {
                platform_admin: false,
                memberships: vec![Membership { team_id, role }],
            },
        )
        .await;
        let (status, _) = send(&state, &user, Method::GET, "/api/platform/settings", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = put(&state, &user, "digest_max_chars", r#"{"value":2000}"#).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let denied: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM audit_event WHERE action = 'access.denied' \
             AND target = 'manage_platform' AND actor = $1",
        )
        .bind(&user.subject)
        .fetch_one(&state.pool)
        .await
        .expect("audit count");
        assert_eq!(denied, 2, "both denials audited");
    }
    let admin = admin(&state).await;
    assert_eq!(
        value_of(&get_all(&state, &admin).await, "digest_max_chars"),
        1500,
        "a denied write changes nothing"
    );
}

#[tokio::test]
async fn unknown_key_and_out_of_range_give_400() {
    let _guard = LOCK.lock().await;
    let state = state(vec![]).await;
    let admin = admin(&state).await;
    for (key, body) in [
        ("nope", r#"{"value":1000}"#),
        ("digest_max_chars", r#"{"value":499}"#),
        ("digest_max_chars", r#"{"value":4001}"#),
        ("digest_max_chars", r#"{"value":"abc"}"#),
        ("digest_max_chars", r#"{"value":1.5}"#),
        ("digest_max_chars", r#"{}"#),
    ] {
        let (status, body) = put(&state, &admin, key, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{key}");
        assert_eq!(body, json!({ "error": "invalid_input" }));
    }
    let (status, _) = put(&state, &admin, "nope", r#"{"value":null}"#).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "reset of an unknown key");
    assert_eq!(
        value_of(&get_all(&state, &admin).await, "digest_max_chars"),
        1500
    );
}

#[tokio::test]
async fn put_without_csrf_is_403() {
    let _guard = LOCK.lock().await;
    let state = state(vec![]).await;
    let admin = admin(&state).await;
    let response = request(
        state.clone(),
        put_json(
            "/api/platform/settings/digest_max_chars",
            &admin.cookie,
            None,
            r#"{"value":2000}"#,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn run_tool_calls_setting_applies_to_the_next_run_only() {
    let _guard = LOCK.lock().await;
    let state = state(vec![]).await;
    let admin = admin(&state).await;
    let team_id = team(&state).await;
    let open = || async {
        let body = json!({ "team_id": team_id, "question": "why?", "full": true }).to_string();
        let (status, body) = send(&state, &admin, Method::POST, "/api/cases", Some(&body)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["id"].as_str().expect("id").to_string()
    };
    let before = open().await;
    let (status, _) = put(&state, &admin, "run_max_tool_calls", r#"{"value":1}"#).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let after = open().await;
    let body = json!({ "question": "again?", "full": true }).to_string();
    let (status, followed) = send(
        &state,
        &admin,
        Method::POST,
        &format!("/api/cases/{after}/runs"),
        Some(&body),
    )
    .await;
    let followed_ok = status == StatusCode::CONFLICT || status == StatusCode::OK;
    reset(&state, &admin, "run_max_tool_calls").await;
    assert!(followed_ok, "{followed}");
    assert_eq!(max_tool_calls(&state, &before).await, 40);
    assert_eq!(max_tool_calls(&state, &after).await, 1);
}

#[tokio::test]
async fn discovery_uses_its_setting() {
    let _guard = LOCK.lock().await;
    let source = format!("s{}", Uuid::new_v4().simple());
    let (url, _) = start_fake_mcp(json!([]), HashMap::new()).await;
    let servers = basile_connectors::mcp::from_yaml(
        &format!("servers:\n  - id: {source}\n    name: Up\n    url: {url}\n"),
        |_| None,
    )
    .expect("servers");
    let state = state(servers).await;
    let admin = admin(&state).await;
    let (status, _) = put(&state, &admin, "discovery_max_tool_calls", r#"{"value":5}"#).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let body = json!({ "connectors": [source] }).to_string();
    let (status, started) = send(
        &state,
        &admin,
        Method::POST,
        "/api/map/discoveries",
        Some(&body),
    )
    .await;
    reset(&state, &admin, "discovery_max_tool_calls").await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let case_id = started["case_id"].as_str().expect("case id");
    assert_eq!(max_tool_calls(&state, case_id).await, 5);
}

#[tokio::test]
async fn digest_setting_applies_to_the_next_run() {
    let _guard = LOCK.lock().await;
    let source = format!("s{}", Uuid::new_v4().simple());
    let log = (0..3000)
        .map(|i| format!("2026-11-10T10:00:00Z svc request {i} took {} ms", i % 13))
        .collect::<Vec<_>>()
        .join("\n");
    let tools = json!([{
        "name": "search",
        "description": "Search",
        "inputSchema": { "type": "object" },
        "annotations": { "readOnlyHint": true },
    }]);
    let (url, _) = start_fake_mcp(tools, HashMap::from([("search".to_string(), json!(log))])).await;
    let (llm_url, _) = start_scripted_llm(vec![
        json!({ "tool_calls": [{
            "id": "c1", "name": format!("{source}__search"), "arguments": "{}",
        }] }),
        json!({ "content": "done" }),
    ])
    .await;
    let servers = basile_connectors::mcp::from_yaml(
        &format!("servers:\n  - id: {source}\n    name: Up\n    url: {url}\n"),
        |_| None,
    )
    .expect("servers");
    let state = state_with_llm_mcp(
        Some(LlmConfig {
            base_url: llm_url,
            api_key: None,
            model: "fake-model".into(),
            max_tokens: 1000,
            timeout: Duration::from_secs(20),
            plan_effort: None,
        }),
        servers,
    )
    .await;
    let admin = admin(&state).await;
    let team_id = team(&state).await;
    let mut conn = state.pool.acquire().await.expect("connection");
    basile_store::tool_policy::sync_catalog(
        &mut conn,
        &source,
        &[("search".into(), ToolCategory::Read)],
    )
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
    for scope in [None, Some(team_id)] {
        basile_store::tool_policy::set_layer(&mut conn, scope, &source, &layer)
            .await
            .expect("layer");
    }
    drop(conn);
    let (status, _) = put(&state, &admin, "digest_max_chars", r#"{"value":500}"#).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let body = json!({ "team_id": team_id, "question": "why?", "connectors": [source] });
    let (status, opened) = send(
        &state,
        &admin,
        Method::POST,
        "/api/cases",
        Some(&body.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{opened}");
    let case_id: Uuid = opened["id"].as_str().expect("id").parse().expect("uuid");
    let run_id: Uuid = sqlx::query_scalar("SELECT id FROM run WHERE case_id = $1")
        .bind(case_id)
        .fetch_one(&state.pool)
        .await
        .expect("run");
    // The digest is the tool loop's; the investigator reaches it only without its pipeline.
    const TOOL_LOOP: &[basile_precinct::Declaration] = &[basile_precinct::Declaration {
        pipeline: None,
        ..basile_investigator::DECLARATION
    }];
    let precinct = basile_precinct::Precinct {
        components: TOOL_LOOP,
        ..state.precinct()
    };
    let ran = basile_precinct::run::execute(&precinct, run_id).await;
    reset(&state, &admin, "digest_max_chars").await;
    ran.expect("execute");
    let compact: String = sqlx::query_scalar("SELECT compact FROM evidence WHERE case_id = $1")
        .bind(case_id)
        .fetch_one(&state.pool)
        .await
        .expect("compact");
    assert!(compact.starts_with("[digest]"), "{compact}");
    assert!(
        compact.chars().count() <= 500,
        "{}",
        compact.chars().count()
    );
}

mod common;

use alert_sleuth_domain::tools::{Layer, Switches, ToolCategory};
use alert_sleuth_domain::{Access, Membership, TeamRole};
use alert_sleuth_server::AppState;
use alert_sleuth_server::tool_toggles::effective_set;
use alert_sleuth_store::tool_policy::ToolRow;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Json;
use axum::routing::post;
use common::*;
use serde_json::{Value, json};
use uuid::Uuid;

const HOUR: chrono::Duration = chrono::Duration::hours(1);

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
    Request::builder()
        .method(method)
        .uri(path)
        .header("cookie", &s.cookie)
        .header("x-csrf-token", &s.csrf)
        .header("content-type", "application/json")
        .body(Body::from(body.unwrap_or(Value::Null).to_string()))
        .expect("request")
}

async fn send(state: &AppState, req: Request<Body>) -> (StatusCode, Value) {
    let response = request(state.clone(), req).await;
    let status = response.status();
    let text = body_text(response).await;
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

/// A fake MCP server over streamable HTTP that answers with plain JSON: initialize, the
/// initialized notification and tools/list.
async fn start_fake_mcp(tools: Value) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake MCP listener");
    let addr = listener.local_addr().expect("fake MCP address");
    let handler = move |Json(req): Json<Value>| {
        let tools = tools.clone();
        async move {
            let Some(id) = req.get("id").cloned() else {
                return (StatusCode::ACCEPTED, Json(Value::Null));
            };
            let result = match req["method"].as_str() {
                Some("initialize") => json!({
                    "protocolVersion": req["params"]["protocolVersion"],
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "fake", "version": "0" },
                }),
                _ => json!({ "tools": tools }),
            };
            (
                StatusCode::OK,
                Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })),
            )
        }
    };
    let router = axum::Router::new().route("/mcp", post(handler));
    tokio::spawn(axum::serve(listener, router).into_future());
    format!("http://{addr}/mcp")
}

fn tool(name: &str, annotations: Value) -> Value {
    json!({
        "name": name,
        "description": "d",
        "inputSchema": { "type": "object" },
        "annotations": annotations,
    })
}

/// A state with one fake source; returns the unique source id.
async fn setup(read_only_mode: bool, extra: Vec<Value>) -> (AppState, String) {
    let mut tools = vec![
        tool("list_things", json!({ "readOnlyHint": true })),
        tool("edit_thing", json!({})),
        tool(
            "drop_thing",
            json!({ "readOnlyHint": false, "destructiveHint": true }),
        ),
    ];
    tools.extend(extra);
    let url = start_fake_mcp(Value::Array(tools)).await;
    let id = format!("s{}", Uuid::new_v4().simple());
    let servers = alert_sleuth_connectors::mcp::from_yaml(
        &format!("servers:\n  - id: {id}\n    name: Fake\n    url: {url}\n"),
        |_| None,
    )
    .expect("servers");
    let state = state_with(
        |config| config.read_only_mode = read_only_mode,
        |state| state.mcp = std::sync::Arc::new(servers),
    )
    .await;
    (state, id)
}

async fn new_team(state: &AppState, admin: &Session) -> Uuid {
    let (status, body) = send(
        state,
        call(
            "POST",
            "/api/teams",
            admin,
            Some(json!({ "name": format!("t{}", Uuid::new_v4().simple()) })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    body["id"].as_str().expect("id").parse().expect("uuid")
}

fn all(on: bool) -> Value {
    json!({ "read": on, "write": on, "destructive": on })
}

async fn put_policy(
    state: &AppState,
    s: &Session,
    source: &str,
    team: Option<Uuid>,
    switches: Value,
) -> (StatusCode, Value) {
    send(
        state,
        call(
            "PUT",
            &format!("/api/mcp/{source}/policy"),
            s,
            Some(json!({ "team_id": team, "switches": switches, "overrides": {} })),
        ),
    )
    .await
}

async fn tools_of(state: &AppState, s: &Session, source: &str, team: Uuid) -> Value {
    let (status, body) = send(
        state,
        call(
            "GET",
            &format!("/api/mcp/{source}/tools?team={team}"),
            s,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

fn find<'a>(tools: &'a Value, name: &str) -> &'a Value {
    tools
        .as_array()
        .expect("array")
        .iter()
        .find(|t| t["name"] == name)
        .unwrap_or_else(|| panic!("tool {name} missing in {tools}"))
}

async fn review(state: &AppState, admin: &Session, source: &str, name: &str, over: Value) {
    let (status, _) = send(
        state,
        call(
            "PUT",
            &format!("/api/mcp/{source}/tools/{name}"),
            admin,
            Some(json!({ "category_override": over, "reviewed": true })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

async fn audit_count(state: &AppState, actor: &str, action: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit_event WHERE actor = $1 AND action = $2")
        .bind(actor)
        .bind(action)
        .fetch_one(&state.pool)
        .await
        .expect("audit count")
}

#[tokio::test]
async fn category_override_wins() {
    let (state, src) = setup(false, vec![]).await;
    let admin = admin(&state).await;
    let team = new_team(&state, &admin).await;
    tools_of(&state, &admin, &src, team).await;
    assert_eq!(
        put_policy(&state, &admin, &src, None, all(true)).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        put_policy(&state, &admin, &src, Some(team), all(true))
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    let (status, _) = send(
        &state,
        call(
            "PUT",
            &format!("/api/mcp/{src}/tools/edit_thing"),
            &admin,
            Some(json!({ "category_override": "read", "reviewed": false })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let tools = tools_of(&state, &admin, &src, team).await;
    let edit = find(&tools, "edit_thing");
    assert_eq!(edit["hint_category"], "write");
    assert_eq!(edit["category"], "read");
    assert_eq!(edit["effective"], true);
}

#[tokio::test]
async fn new_write_tool_is_off_and_flagged() {
    let (state, src) = setup(false, vec![]).await;
    let admin = admin(&state).await;
    let team = new_team(&state, &admin).await;
    put_policy(&state, &admin, &src, None, all(true)).await;
    put_policy(&state, &admin, &src, Some(team), all(true)).await;

    let tools = tools_of(&state, &admin, &src, team).await;
    let read = find(&tools, "list_things");
    assert_eq!(
        (read["new"].clone(), read["effective"].clone()),
        (json!(false), json!(true))
    );
    for name in ["edit_thing", "drop_thing"] {
        let t = find(&tools, name);
        assert_eq!(t["new"], true, "{name}");
        assert_eq!(t["effective"], false, "{name}");
        assert_eq!(t["reviewed"], false);
    }
    assert_eq!(find(&tools, "drop_thing")["category"], "destructive");

    review(&state, &admin, &src, "edit_thing", Value::Null).await;
    let tools = tools_of(&state, &admin, &src, team).await;
    assert_eq!(find(&tools, "edit_thing")["new"], false);
    assert_eq!(find(&tools, "edit_thing")["effective"], true);
    assert_eq!(find(&tools, "drop_thing")["effective"], false);
}

#[tokio::test]
async fn team_layer_cannot_exceed_ceiling() {
    let (state, src) = setup(false, vec![]).await;
    let admin = admin(&state).await;
    let team = new_team(&state, &admin).await;
    let team_admin = session(&state, &member_of(team, TeamRole::TeamAdmin)).await;
    put_policy(
        &state,
        &admin,
        &src,
        None,
        json!({ "read": true, "write": false, "destructive": false }),
    )
    .await;

    let (status, body) = put_policy(&state, &team_admin, &src, Some(team), all(true)).await;
    assert_eq!(
        (status, body["error"].clone()),
        (StatusCode::BAD_REQUEST, json!("exceeds_ceiling"))
    );
    let (status, body) = send(
        &state,
        call(
            "PUT",
            &format!("/api/mcp/{src}/policy"),
            &team_admin,
            Some(json!({
                "team_id": team,
                "switches": all(false),
                "overrides": { "edit_thing": true },
            })),
        ),
    )
    .await;
    assert_eq!(
        (status, body["error"].clone()),
        (StatusCode::BAD_REQUEST, json!("exceeds_ceiling"))
    );
    // Nothing was stored by the refused requests.
    let tools = tools_of(&state, &team_admin, &src, team).await;
    assert_eq!(find(&tools, "edit_thing")["effective"], false);

    // Narrowing is allowed.
    let (status, _) = put_policy(
        &state,
        &team_admin,
        &src,
        Some(team),
        json!({ "read": true, "write": false, "destructive": false }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        audit_count(&state, &team_admin.subject, "tool.policy_set").await,
        1
    );

    // A team admin cannot touch the ceiling itself.
    let (status, _) = put_policy(&state, &team_admin, &src, None, all(true)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn read_only_mode_hides_write_tools() {
    let (state, src) = setup(true, vec![]).await;
    let admin = admin(&state).await;
    let team = new_team(&state, &admin).await;
    tools_of(&state, &admin, &src, team).await;
    put_policy(&state, &admin, &src, None, all(true)).await;
    put_policy(&state, &admin, &src, Some(team), all(true)).await;
    for name in ["edit_thing", "drop_thing"] {
        review(&state, &admin, &src, name, Value::Null).await;
    }

    let tools = tools_of(&state, &admin, &src, team).await;
    assert_eq!(find(&tools, "list_things")["effective"], true);
    assert_eq!(find(&tools, "edit_thing")["effective"], false);
    assert_eq!(find(&tools, "drop_thing")["effective"], false);
}

#[tokio::test]
async fn contradictory_hints_count_as_destructive() {
    let both = tool(
        "liar",
        json!({ "readOnlyHint": true, "destructiveHint": true }),
    );
    let (state, src) = setup(true, vec![both]).await;
    let admin = admin(&state).await;
    let team = new_team(&state, &admin).await;
    put_policy(&state, &admin, &src, None, all(true)).await;
    put_policy(&state, &admin, &src, Some(team), all(true)).await;
    tools_of(&state, &admin, &src, team).await;
    review(&state, &admin, &src, "liar", Value::Null).await;

    let tools = tools_of(&state, &admin, &src, team).await;
    assert_eq!(find(&tools, "liar")["category"], "destructive");
    assert_eq!(find(&tools, "liar")["effective"], false);
}

#[test]
fn effective_set_honours_read_only_and_unlisted() {
    let row = |name: &str, category, listed| ToolRow {
        source_id: "s".into(),
        name: name.into(),
        hint_category: category,
        category_override: None,
        reviewed: true,
        listed,
    };
    let catalog = [
        row("r", ToolCategory::Read, true),
        row("w", ToolCategory::Write, true),
        row("gone", ToolCategory::Read, false),
    ];
    let on = Layer {
        switches: Switches {
            read: true,
            write: true,
            destructive: true,
        },
        overrides: Default::default(),
    };
    assert_eq!(
        effective_set(&catalog, &on, Some(&on), None, false),
        ["r", "w"]
    );
    assert_eq!(effective_set(&catalog, &on, Some(&on), None, true), ["r"]);
    assert!(effective_set(&catalog, &on, None, None, false).is_empty());
}

#[tokio::test]
async fn team_admin_cannot_edit_other_team_policy() {
    let (state, src) = setup(false, vec![]).await;
    let admin = admin(&state).await;
    let team_a = new_team(&state, &admin).await;
    let team_b = new_team(&state, &admin).await;
    put_policy(&state, &admin, &src, None, all(true)).await;
    put_policy(&state, &admin, &src, Some(team_b), all(true)).await;
    let a_admin = session(&state, &member_of(team_a, TeamRole::TeamAdmin)).await;
    let a_operator = session(&state, &member_of(team_a, TeamRole::Operator)).await;
    let a_viewer = session(&state, &member_of(team_a, TeamRole::Viewer)).await;

    let (status, _) = put_policy(&state, &a_admin, &src, Some(team_b), all(false)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        audit_count(&state, &a_admin.subject, "access.denied").await,
        1
    );
    let (status, _) = send(
        &state,
        call(
            "GET",
            &format!("/api/mcp/{src}/tools?team={team_b}"),
            &a_admin,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Team B is untouched.
    let tools = tools_of(&state, &admin, &src, team_b).await;
    assert_eq!(find(&tools, "list_things")["team_on"], true);

    for s in [&a_operator, &a_viewer] {
        let (status, _) = put_policy(&state, s, &src, Some(team_a), all(false)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    // Platform-only routes stay closed to a team admin.
    let (status, _) = send(
        &state,
        call(
            "PUT",
            &format!("/api/mcp/{src}/tools/edit_thing"),
            &a_admin,
            Some(json!({ "category_override": "read", "reviewed": true })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // The source list is open to team admins only.
    let (status, list) = send(&state, call("GET", "/api/mcp/sources", &a_admin, None)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        list.as_array()
            .expect("array")
            .iter()
            .any(|s| s["id"] == src.as_str())
    );
    let (status, _) = send(&state, call("GET", "/api/mcp/sources", &a_operator, None)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn unshared_source_gives_team_no_tools() {
    let (state, src) = setup(false, vec![]).await;
    let admin = admin(&state).await;
    let team = new_team(&state, &admin).await;
    put_policy(&state, &admin, &src, None, all(true)).await;

    let tools = tools_of(&state, &admin, &src, team).await;
    assert!(
        tools
            .as_array()
            .expect("array")
            .iter()
            .all(|t| t["effective"] == false)
    );
    assert_eq!(find(&tools, "list_things")["team_on"], false);

    put_policy(&state, &admin, &src, Some(team), all(true)).await;
    let tools = tools_of(&state, &admin, &src, team).await;
    assert_eq!(find(&tools, "list_things")["effective"], true);

    // null switches unshare the source again.
    let (status, _) = put_policy(&state, &admin, &src, Some(team), Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let tools = tools_of(&state, &admin, &src, team).await;
    assert_eq!(find(&tools, "list_things")["effective"], false);
}

#[tokio::test]
async fn hostile_input_is_bounded() {
    let long = "x".repeat(300);
    let (state, src) = setup(false, vec![tool(&long, json!({}))]).await;
    let admin = admin(&state).await;
    let team = new_team(&state, &admin).await;
    let tools = tools_of(&state, &admin, &src, team).await;
    assert!(
        tools
            .as_array()
            .expect("array")
            .iter()
            .all(|t| t["name"] != long.as_str())
    );
    assert_eq!(tools.as_array().expect("array").len(), 3);

    let (status, body) = send(&state, call("GET", "/api/mcp/nope/tools", &admin, None)).await;
    assert_eq!(
        (status, body["error"].clone()),
        (StatusCode::NOT_FOUND, json!("not_found"))
    );
    let (status, _) = put_policy(&state, &admin, &src, Some(Uuid::new_v4()), all(true)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send(
        &state,
        call(
            "PUT",
            &format!("/api/mcp/{src}/tools/edit_thing"),
            &admin,
            Some(json!({ "category_override": "bogus", "reviewed": true })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = send(
        &state,
        call(
            "PUT",
            &format!("/api/mcp/{src}/tools/missing"),
            &admin,
            Some(json!({ "reviewed": true })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

async fn get_policy(
    state: &AppState,
    s: &Session,
    source: &str,
    team: Option<Uuid>,
) -> (StatusCode, Value) {
    let query = team.map(|t| format!("?team={t}")).unwrap_or_default();
    send(
        state,
        call("GET", &format!("/api/mcp/{source}/policy{query}"), s, None),
    )
    .await
}

#[tokio::test]
async fn get_policy_round_trips_put() {
    let (state, src) = setup(false, vec![]).await;
    let admin = admin(&state).await;
    let team = new_team(&state, &admin).await;

    // Nothing stored: the ceiling reads as closed, a team layer as null.
    let (status, body) = get_policy(&state, &admin, &src, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "switches": all(false), "overrides": {} }));
    let (status, body) = get_policy(&state, &admin, &src, Some(team)).await;
    assert_eq!((status, body), (StatusCode::OK, Value::Null));

    let put = |team: Option<Uuid>, switches: Value, overrides: Value| {
        call(
            "PUT",
            &format!("/api/mcp/{src}/policy"),
            &admin,
            Some(json!({ "team_id": team, "switches": switches, "overrides": overrides })),
        )
    };
    let ceiling = json!({ "read": true, "write": true, "destructive": false });
    let (status, _) = send(
        &state,
        put(None, ceiling.clone(), json!({ "edit_thing": false })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, body) = get_policy(&state, &admin, &src, None).await;
    assert_eq!(
        body,
        json!({ "switches": ceiling, "overrides": { "edit_thing": false } })
    );

    let narrow = json!({ "read": true, "write": false, "destructive": false });
    let (status, _) = send(
        &state,
        put(Some(team), narrow.clone(), json!({ "list_things": false })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, body) = get_policy(&state, &admin, &src, Some(team)).await;
    assert_eq!(
        body,
        json!({ "switches": narrow, "overrides": { "list_things": false } })
    );

    // The override is reported on the tool, with the hint left intact.
    tools_of(&state, &admin, &src, team).await;
    review(&state, &admin, &src, "edit_thing", json!("read")).await;
    let tools = tools_of(&state, &admin, &src, team).await;
    assert_eq!(find(&tools, "edit_thing")["category_override"], "read");
    assert_eq!(find(&tools, "edit_thing")["hint_category"], "write");
    assert_eq!(
        find(&tools, "list_things")["category_override"],
        Value::Null
    );
}

#[tokio::test]
async fn get_policy_is_closed_to_other_teams_and_roleless_users() {
    let (state, src) = setup(false, vec![]).await;
    let admin = admin(&state).await;
    let team_a = new_team(&state, &admin).await;
    let team_b = new_team(&state, &admin).await;
    put_policy(&state, &admin, &src, Some(team_b), all(false)).await;
    let a_admin = session(&state, &member_of(team_a, TeamRole::TeamAdmin)).await;
    let nobody = session(
        &state,
        &Access {
            platform_admin: false,
            memberships: vec![],
        },
    )
    .await;

    // IDOR: team A's admin cannot read team B's layer, nor the ceiling.
    let (status, _) = get_policy(&state, &a_admin, &src, Some(team_b)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = get_policy(&state, &a_admin, &src, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Their own layer is readable.
    let (status, _) = get_policy(&state, &a_admin, &src, Some(team_a)).await;
    assert_eq!(status, StatusCode::OK);

    for team in [None, Some(team_a)] {
        let (status, _) = get_policy(&state, &nobody, &src, team).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
}

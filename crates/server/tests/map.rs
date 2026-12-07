mod common;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use basile_connectors::llm::LlmConfig;
use basile_domain::memory::Refusal;
use basile_domain::tools::{Layer, Switches, ToolCategory};
use basile_domain::{Access, Membership, TeamRole};
use basile_precinct::run;
use basile_precinct::toolset::discovery_toolset;
use basile_server::AppState;
use basile_store::cases::{self, NewEvidence};
use basile_store::{map, teams, tool_policy};
use common::*;
use serde_json::{Value, json};
use uuid::Uuid;

struct Fx {
    state: AppState,
    /// A reachable source with a read tool `query` and a write tool `change`.
    source: String,
    llm: Arc<Mutex<Vec<Value>>>,
}

fn call(id: &str, name: &str, arguments: &Value) -> Value {
    let text = arguments.to_string().replace("\"{E}\"", "{E}");
    json!({ "id": id, "name": name, "arguments": text })
}

fn calls(list: Vec<Value>) -> Value {
    json!({ "tool_calls": list })
}

/// Open the ceiling of `source` for the given tools, all categories on.
async fn open_source(state: &AppState, source: &str, tools: &[(&str, ToolCategory)]) {
    let mut conn = state.pool.acquire().await.expect("connection");
    let listed: Vec<(String, ToolCategory)> =
        tools.iter().map(|(n, c)| ((*n).into(), *c)).collect();
    tool_policy::sync_catalog(&mut conn, source, &listed)
        .await
        .expect("catalog");
    let layer = Layer {
        switches: Switches {
            read: true,
            write: true,
            destructive: true,
        },
        overrides: BTreeMap::new(),
    };
    tool_policy::set_layer(&mut conn, None, source, &layer)
        .await
        .expect("ceiling");
}

/// One reachable source, a source whose server is down, and a scripted model.
async fn fx(script: impl FnOnce(&str) -> Vec<Value>) -> (Fx, String) {
    let source = format!("s{}", Uuid::new_v4().simple());
    let down = format!("s{}", Uuid::new_v4().simple());
    let tools = json!([
        { "name": "query", "description": "Query", "inputSchema": { "type": "object" },
          "annotations": { "readOnlyHint": true } },
        { "name": "change", "description": "Change", "inputSchema": { "type": "object" },
          "annotations": { "readOnlyHint": false } },
    ]);
    let results = HashMap::from([("query".to_string(), json!("rows of deploy/checkout"))]);
    let (url, _) = start_fake_mcp(tools, results).await;
    let (llm_url, llm) = start_scripted_llm(script(&source)).await;
    let servers = basile_connectors::mcp::from_yaml(
        &format!(
            "servers:\n  - id: {source}\n    name: Up\n    url: {url}\n  - id: {down}\n    name: Down\n    url: http://127.0.0.1:1/mcp\n"
        ),
        |_| None,
    )
    .expect("servers");
    let state = state_with_llm_mcp(
        Some(LlmConfig {
            base_url: llm_url,
            api_key: None,
            model: "fake-model".into(),
            max_tokens: 1000,
            timeout: std::time::Duration::from_secs(20),
            plan_effort: None,
        }),
        servers,
    )
    .await;
    open_source(
        &state,
        &source,
        &[
            ("query", ToolCategory::Read),
            ("change", ToolCategory::Write),
        ],
    )
    .await;
    open_source(&state, &down, &[("query", ToolCategory::Read)]).await;
    (Fx { state, source, llm }, down)
}

struct Who {
    subject: String,
    cookie: String,
    csrf: String,
}

async fn who(fx: &Fx, access: Access) -> Who {
    let (subject, cookie, csrf) = login_with(&fx.state, &access, time::Duration::hours(1)).await;
    Who {
        subject,
        cookie,
        csrf,
    }
}

async fn admin(fx: &Fx) -> Who {
    who(
        fx,
        Access {
            platform_admin: true,
            memberships: vec![],
        },
    )
    .await
}

async fn member(fx: &Fx, role: TeamRole) -> (Who, Uuid) {
    let mut conn = fx.state.pool.acquire().await.expect("connection");
    let team = teams::create(&mut conn, &format!("t{}", Uuid::new_v4().simple()))
        .await
        .expect("team")
        .id
        .0;
    drop(conn);
    let access = Access {
        platform_admin: false,
        memberships: vec![Membership {
            team_id: team,
            role,
        }],
    };
    (who(fx, access).await, team)
}

async fn send(
    fx: &Fx,
    who: &Who,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("cookie", &who.cookie)
        .header("x-csrf-token", &who.csrf)
        .header("content-type", "application/json")
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .expect("request");
    let response = request_of(fx, request).await;
    let status = response.status();
    let text = body_text(response).await;
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

async fn request_of(fx: &Fx, request: Request<Body>) -> axum::response::Response {
    common::request(fx.state.clone(), request).await
}

/// Start a discovery as an admin; the queued job is dropped because the queue is global.
async fn start(fx: &Fx, connectors: &[&str]) -> (Uuid, Uuid) {
    let admin = admin(fx).await;
    let (status, body) = send(
        fx,
        &admin,
        Method::POST,
        "/api/map/discoveries",
        Some(json!({ "connectors": connectors })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let run_id: Uuid = body["run_id"]
        .as_str()
        .expect("run id")
        .parse()
        .expect("uuid");
    sqlx::query("DELETE FROM job WHERE payload->>'run_id' = $1")
        .bind(run_id.to_string())
        .execute(&fx.state.pool)
        .await
        .expect("drop queued job");
    (
        body["case_id"]
            .as_str()
            .expect("case id")
            .parse()
            .expect("uuid"),
        run_id,
    )
}

async fn steps(fx: &Fx, run_id: Uuid) -> Vec<(String, Value)> {
    let mut conn = fx.state.pool.acquire().await.expect("connection");
    cases::steps_after(&mut conn, run_id, -1)
        .await
        .expect("steps")
        .into_iter()
        .map(|s| (s.kind.to_string(), s.payload.0))
        .collect()
}

fn memory_answer(all: &[(String, Value)]) -> Value {
    let text = all
        .iter()
        .find(|(k, _)| k == "memory")
        .and_then(|(_, p)| p["text"].as_str())
        .expect("memory step");
    serde_json::from_str(text).expect("memory answer is JSON")
}

fn query_then_propose(src: &str, proposal: &Value) -> Vec<Value> {
    vec![
        calls(vec![call(
            "c1",
            &format!("{src}__query"),
            &json!({ "q": "app=checkout" }),
        )]),
        calls(vec![call("m1", "memory_propose", proposal)]),
        json!({ "content": "done" }),
    ]
}

#[tokio::test]
async fn discovery_proposes_entries_one_refused() {
    let marker = Uuid::new_v4().simple().to_string();
    let (entity, absent) = (format!("checkout-{marker}"), format!("app=absent-{marker}"));
    let (e, a) = (entity.clone(), absent.clone());
    let (fx, _) = fx(move |src| {
        let entry = |entity: &str, selector: &str| {
            json!({ "entity": entity, "kind": "service", "source": src, "selector": selector,
                    "evidence_id": "{E}" })
        };
        query_then_propose(
            src,
            &json!({
                "entries": [entry(&e, "app=checkout"), entry(&format!("other-{e}"), &a)],
                "notes": [
                    { "source": src, "body": format!("note {e}") },
                    { "source": "unknown-source", "body": "x" },
                ],
            }),
        )
    })
    .await;
    let (_, run_id) = start(&fx, &[&fx.source]).await;
    run::execute(&fx.state.precinct(), run_id)
        .await
        .expect("run");

    let answer = memory_answer(&steps(&fx, run_id).await);
    assert_eq!(answer["stored"], 2, "{answer}");
    assert_eq!(
        answer["refused"],
        json!([
            { "kind": "entry", "index": 1, "reason": Refusal::SelectorNotInArguments.message() },
            { "kind": "note", "index": 1, "reason": Refusal::UnknownSource.message() },
        ])
    );
    let mut conn = fx.state.pool.acquire().await.expect("connection");
    let aliases = map::list(&mut conn, Some(&fx.source), None, None, None)
        .await
        .expect("list");
    let stored: Vec<_> = aliases.iter().filter(|a| a.entity == entity).collect();
    assert_eq!(stored.len(), 1, "the valid entry is kept");
    assert_eq!(
        (&*stored[0].origin, &*stored[0].status),
        ("discovered", "proposed")
    );
    assert!(
        !aliases
            .iter()
            .any(|a| a.entity == format!("other-{entity}"))
    );
    let notes = map::all_notes(&mut conn).await.expect("notes");
    let note = notes
        .iter()
        .find(|n| n.source == fx.source)
        .expect("note stored");
    assert_eq!(
        (&*note.body, &*note.status),
        (&*format!("note {entity}"), "proposed")
    );
}

#[tokio::test]
async fn discovery_stops_proposing_past_the_per_run_cap() {
    let (fx, _) = fx(|src| {
        let entry = json!({ "entity": "capped", "kind": "service", "source": src,
                            "selector": "app=checkout", "evidence_id": "{E}" });
        query_then_propose(src, &json!({ "entries": [entry] }))
    })
    .await;
    let (case_id, run_id) = start(&fx, &[&fx.source]).await;
    let mut conn = fx.state.pool.acquire().await.expect("connection");
    let evidence = cases::add_evidence(
        &mut conn,
        NewEvidence {
            case_id,
            run_id,
            source: fx.source.clone(),
            tool: "query".into(),
            arguments: json!({}),
            raw: "rows".into(),
            raw_sha256: "0".repeat(64),
            raw_chars: 4,
            truncated: false,
            compact: "rows".into(),
            admission: "admitted".into(),
            via_unverified: false,
        },
    )
    .await
    .expect("evidence");
    let marker = Uuid::new_v4().simple().to_string();
    for i in 0..500 {
        map::store_alias(
            &mut conn,
            &format!("pre-{marker}-{i}"),
            "other",
            &fx.source,
            "x",
            "discovered",
            "proposed",
            Some(evidence),
        )
        .await
        .expect("pre-stored alias");
    }
    drop(conn);
    run::execute(&fx.state.precinct(), run_id)
        .await
        .expect("run");

    let answer = memory_answer(&steps(&fx, run_id).await);
    assert_eq!(answer["stored"], 0, "{answer}");
    assert_eq!(answer["refused"][0]["reason"], Refusal::RunLimit.message());
}

#[tokio::test]
async fn discovery_names_an_unreachable_source() {
    let (fx, down) = fx(|_| vec![json!({ "content": "done" })]).await;
    let (_, run_id) = start(&fx, &[&fx.source, &down]).await;
    run::execute(&fx.state.precinct(), run_id)
        .await
        .expect("run");

    let all = steps(&fx, run_id).await;
    let question = all[0].1["text"].as_str().expect("question text");
    assert!(
        question.contains(&format!("Unreachable when the run started: {down}.")),
        "{question}"
    );
    assert!(!question.contains(&format!("started: {}", fx.source)));
    let mut conn = fx.state.pool.acquire().await.expect("connection");
    let run = cases::get_run(&mut conn, run_id)
        .await
        .expect("get")
        .expect("run");
    assert_eq!(&*run.status, "succeeded");
}

#[tokio::test]
async fn discovery_toolset_is_read_only() {
    let (fx, _) = fx(|_| vec![json!({ "content": "done" })]).await;
    let (toolset, unreachable) =
        discovery_toolset(&fx.state.precinct(), std::slice::from_ref(&fx.source), None)
            .await
            .expect("toolset");
    assert!(unreachable.is_empty());
    let names: Vec<&str> = toolset.iter().map(|t| t.name.as_str()).collect();
    assert!(names.contains(&format!("{}__query", fx.source).as_str()));
    assert!(!names.iter().any(|n| n.ends_with("__change")), "{names:?}");
    assert!(names.contains(&"memory_propose"));
    assert!(!names.contains(&"memory_remember"));
}

#[tokio::test]
async fn discovery_uses_its_own_system_prompt() {
    let (fx, _) = fx(|_| vec![json!({ "content": "done" })]).await;
    let (_, run_id) = start(&fx, &[&fx.source]).await;
    run::execute(&fx.state.precinct(), run_id)
        .await
        .expect("run");
    let sent = fx.llm.lock().expect("lock").clone();
    let content = sent[0]["messages"][0]["content"]
        .as_str()
        .unwrap_or_default();
    assert!(content.starts_with(basile_discovery::SYSTEM));
}

#[tokio::test]
async fn team_member_cannot_read_a_discovery_case() {
    let (fx, _) = fx(|_| vec![json!({ "content": "done" })]).await;
    let (case_id, _) = start(&fx, &[&fx.source]).await;
    let (operator, team) = member(&fx, TeamRole::Operator).await;
    let (status, _) = send(
        &fx,
        &operator,
        Method::GET,
        &format!("/api/cases/{case_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, listed) = send(&fx, &operator, Method::GET, "/api/cases", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !listed.to_string().contains(&case_id.to_string()),
        "team history lists it"
    );
    let mut conn = fx.state.pool.acquire().await.expect("connection");
    let of_team = cases::list_for_teams(&mut conn, &[team], 100)
        .await
        .expect("list");
    assert!(of_team.is_empty());

    let (status, body) = send(
        &fx,
        &admin(&fx).await,
        Method::GET,
        &format!("/api/cases/{case_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["case"]["kind"], "discovery");
}

#[tokio::test]
async fn follow_up_on_a_discovery_is_refused() {
    let (fx, _) = fx(|_| vec![json!({ "content": "done" })]).await;
    let (case_id, _) = start(&fx, &[&fx.source]).await;
    let (status, body) = send(
        &fx,
        &admin(&fx).await,
        Method::POST,
        &format!("/api/cases/{case_id}/runs"),
        Some(json!({ "question": "again?" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

#[tokio::test]
async fn discovery_endpoints_need_manage_platform() {
    let (fx, down) = fx(|_| vec![json!({ "content": "done" })]).await;
    for role in [TeamRole::Operator, TeamRole::Viewer] {
        let (user, _) = member(&fx, role).await;
        let (status, _) = send(
            &fx,
            &user,
            Method::POST,
            "/api/map/discoveries",
            Some(json!({ "connectors": [fx.source] })),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = send(&fx, &user, Method::GET, "/api/map/discoveries", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let denied: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM audit_event WHERE action = 'access.denied' \
             AND target = 'manage_platform' AND actor = $1",
        )
        .bind(&user.subject)
        .fetch_one(&fx.state.pool)
        .await
        .expect("audit count");
        assert_eq!(denied, 2, "both denials audited");
    }

    let admin = admin(&fx).await;
    for bad in [
        json!([]),
        json!(["unknown-source"]),
        json!([fx.source, "unknown-source"]),
    ] {
        let (status, _) = send(
            &fx,
            &admin,
            Method::POST,
            "/api/map/discoveries",
            Some(json!({ "connectors": bad })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let (case_id, _) = start(&fx, &[&fx.source, &fx.source, &down]).await;
    let (status, listed) = send(&fx, &admin, Method::GET, "/api/map/discoveries", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(listed.to_string().contains(&case_id.to_string()));
    let details: Value = sqlx::query_scalar(
        "SELECT details FROM audit_event WHERE action = 'discovery.started' AND target = $1",
    )
    .bind(case_id.to_string())
    .fetch_one(&fx.state.pool)
    .await
    .expect("audit row");
    let mut ids = vec![fx.source.clone(), down];
    ids.sort();
    assert_eq!(
        details,
        json!({ "connectors": ids }),
        "ids only, deduplicated"
    );
}

async fn put_alias(fx: &Fx, who: &Who, id: i64, body: Value) -> (StatusCode, Value) {
    send(
        fx,
        who,
        Method::PUT,
        &format!("/api/map/aliases/{id}"),
        Some(body),
    )
    .await
}

fn new_alias(fx: &Fx, entity: &str, selector: &str) -> Value {
    json!({ "entity": entity, "kind": "service", "source": fx.source, "selector": selector })
}

#[tokio::test]
async fn map_endpoints_need_manage_platform() {
    let (fx, _) = fx(|_| vec![json!({ "content": "done" })]).await;
    for role in [TeamRole::Operator, TeamRole::Viewer] {
        let (user, _) = member(&fx, role).await;
        let calls = [
            (Method::GET, "/api/map".to_string(), None),
            (
                Method::POST,
                "/api/map/aliases".into(),
                Some(new_alias(&fx, "e", "s")),
            ),
            (
                Method::PUT,
                "/api/map/aliases/1".into(),
                Some(json!({ "action": "confirm" })),
            ),
            (
                Method::PUT,
                format!("/api/map/notes/{}", fx.source),
                Some(json!({ "status": "confirmed" })),
            ),
        ];
        for (method, path, body) in calls {
            let (status, _) = send(&fx, &user, method, &path, body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        }
        let denied: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM audit_event WHERE action = 'access.denied' \
             AND target = 'manage_platform' AND actor = $1",
        )
        .bind(&user.subject)
        .fetch_one(&fx.state.pool)
        .await
        .expect("audit count");
        assert_eq!(denied, 4, "every denial audited");
    }
}

#[tokio::test]
async fn admin_adds_corrects_and_rejects_an_alias() {
    let (fx, _) = fx(|_| vec![json!({ "content": "done" })]).await;
    let admin = admin(&fx).await;
    let entity = format!("svc-{}", Uuid::new_v4().simple());
    let (status, body) = send(
        &fx,
        &admin,
        Method::POST,
        "/api/map/aliases",
        Some(new_alias(&fx, &entity, "old")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["id"].as_i64().expect("id");
    let (status, body) = send(
        &fx,
        &admin,
        Method::POST,
        "/api/map/aliases",
        Some(new_alias(&fx, &entity, "old")),
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::CONFLICT, Some("already_exists"))
    );

    let other = send(
        &fx,
        &admin,
        Method::POST,
        "/api/map/aliases",
        Some(new_alias(&fx, &entity, "taken")),
    )
    .await;
    assert_eq!(other.0, StatusCode::CREATED);
    let (status, body) = put_alias(
        &fx,
        &admin,
        id,
        json!({ "action": "correct", "selector": "taken" }),
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::CONFLICT, Some("already_exists"))
    );

    sqlx::query("UPDATE entity_alias SET misses_in_a_row = 3, status = 'proposed' WHERE id = $1")
        .bind(id)
        .execute(&fx.state.pool)
        .await
        .expect("seed misses");
    let (status, _) = put_alias(
        &fx,
        &admin,
        id,
        json!({ "action": "correct", "selector": " new " }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let row: (String, String, String, i64) = sqlx::query_as(
        "SELECT selector, status, origin, misses_in_a_row FROM entity_alias WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&fx.state.pool)
    .await
    .expect("alias");
    assert_eq!(row, ("new".into(), "confirmed".into(), "manual".into(), 0));

    sqlx::query("UPDATE entity_alias SET misses_in_a_row = 3, status = 'proposed' WHERE id = $1")
        .bind(id)
        .execute(&fx.state.pool)
        .await
        .expect("seed misses");
    let (status, _) = put_alias(&fx, &admin, id, json!({ "action": "confirm" })).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let misses: i64 = sqlx::query_scalar("SELECT misses_in_a_row FROM entity_alias WHERE id = $1")
        .bind(id)
        .fetch_one(&fx.state.pool)
        .await
        .expect("misses");
    assert_eq!(misses, 0, "confirming clears the miss streak");

    let (status, _) = put_alias(&fx, &admin, id, json!({ "action": "reject" })).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, listed) = send(
        &fx,
        &admin,
        Method::GET,
        &format!("/api/map?status=rejected&source={}&q={entity}", fx.source),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let aliases = listed["aliases"].as_array().expect("aliases");
    assert_eq!(aliases.len(), 1);
    assert_eq!(aliases[0]["id"].as_i64(), Some(id));
    assert!(listed["sources"].to_string().contains(&fx.source));

    assert_eq!(
        put_alias(&fx, &admin, i64::MAX, json!({ "action": "confirm" }))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        put_alias(&fx, &admin, id, json!({ "action": "delete" }))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        put_alias(&fx, &admin, id, json!({ "action": "correct" }))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn manual_selector_is_stored_redacted() {
    let (fx, _) = fx(|_| vec![json!({ "content": "done" })]).await;
    let admin = admin(&fx).await;
    let token = "Bearer abcdef0123456789abcdef0123456789";
    let entity = format!("svc-{}", Uuid::new_v4().simple());
    let (status, body) = send(
        &fx,
        &admin,
        Method::POST,
        "/api/map/aliases",
        Some(new_alias(&fx, &entity, &format!("job {token}"))),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, _) = send(
        &fx,
        &admin,
        Method::PUT,
        &format!("/api/map/notes/{}", fx.source),
        Some(json!({ "body": format!("auth {token}") })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let stored: String = sqlx::query_scalar("SELECT selector FROM entity_alias WHERE id = $1")
        .bind(body["id"].as_i64())
        .fetch_one(&fx.state.pool)
        .await
        .expect("selector");
    let note: String = sqlx::query_scalar("SELECT body FROM source_note WHERE source = $1")
        .bind(&fx.source)
        .fetch_one(&fx.state.pool)
        .await
        .expect("note");
    for text in [&stored, &note] {
        assert!(!text.contains("abcdef0123456789"), "{text}");
    }
}

#[tokio::test]
async fn audit_of_map_changes_carries_ids_only() {
    let (fx, _) = fx(|_| vec![json!({ "content": "done" })]).await;
    let admin = admin(&fx).await;
    let marker = format!("marker-{}", Uuid::new_v4().simple());
    let entity = format!("svc-{}", Uuid::new_v4().simple());
    let (_, body) = send(
        &fx,
        &admin,
        Method::POST,
        "/api/map/aliases",
        Some(new_alias(&fx, &entity, &marker)),
    )
    .await;
    let id = body["id"].as_i64().expect("id");
    put_alias(
        &fx,
        &admin,
        id,
        json!({ "action": "correct", "selector": format!("{marker}-2") }),
    )
    .await;
    send(
        &fx,
        &admin,
        Method::PUT,
        &format!("/api/map/notes/{}", fx.source),
        Some(json!({ "body": format!("note {marker}") })),
    )
    .await;
    let rows: Vec<(String, String, Value)> = sqlx::query_as(
        "SELECT action, target, details FROM audit_event \
         WHERE actor = $1 AND action LIKE 'map.%' ORDER BY id",
    )
    .bind(&admin.subject)
    .fetch_all(&fx.state.pool)
    .await
    .expect("audit");
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1].2, json!({ "alias_id": id, "action": "correct" }));
    assert_eq!(rows[2].2, json!({ "source": fx.source, "action": "edit" }));
    for (action, target, details) in &rows {
        let text = format!("{action} {target} {details}");
        assert!(!text.contains(&marker) && !text.contains(&entity), "{text}");
    }
}

#[tokio::test]
async fn hostile_map_input_is_a_400() {
    let (fx, _) = fx(|_| vec![json!({ "content": "done" })]).await;
    let admin = admin(&fx).await;
    let long = "x".repeat(129);
    let mut bad_kind = new_alias(&fx, "e", "s");
    bad_kind["kind"] = json!("planet");
    let mut bad_source = new_alias(&fx, "e", "s");
    bad_source["source"] = json!("nope");
    for body in [
        new_alias(&fx, &long, "s"),
        bad_kind,
        bad_source,
        json!([1]),
        json!({}),
    ] {
        let (status, _) = send(&fx, &admin, Method::POST, "/api/map/aliases", Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let note = format!("/api/map/notes/{}", fx.source);
    for body in [
        json!({ "body": "n".repeat(2001) }),
        json!({ "body": 5 }),
        json!({ "status": "proposed" }),
        json!({}),
    ] {
        let (status, _) = send(&fx, &admin, Method::PUT, &note, Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let (status, _) = send(
        &fx,
        &admin,
        Method::PUT,
        "/api/map/notes/nope",
        Some(json!({ "status": "confirmed" })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    for query in [
        format!("q={long}"),
        "status=weird".into(),
        "origin=weird".into(),
        "source=nope".into(),
    ] {
        let (status, _) = send(&fx, &admin, Method::GET, &format!("/api/map?{query}"), None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
    }
}

#[tokio::test]
async fn redaction_cannot_push_a_field_past_its_limit() {
    let (fx, _) = fx(|_| vec![json!({ "content": "done" })]).await;
    let admin = admin(&fx).await;
    let secret = " token=abc123";
    let long_selector = format!("{}{secret}", "s".repeat(495));
    let long_entity = format!("{}{secret}", "e".repeat(110));
    for body in [
        new_alias(&fx, "e", &long_selector),
        new_alias(&fx, &long_entity, "s"),
    ] {
        let (status, _) = send(&fx, &admin, Method::POST, "/api/map/aliases", Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn a_line_break_in_a_selector_is_refused() {
    let (fx, _) = fx(|_| vec![json!({ "content": "done" })]).await;
    let admin = admin(&fx).await;
    let entity = format!("svc-{}", Uuid::new_v4().simple());
    let (status, body) = send(
        &fx,
        &admin,
        Method::POST,
        "/api/map/aliases",
        Some(new_alias(&fx, &entity, "ok\n- forged (service): loki x")),
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_input"))
    );
    let (status, body) = send(
        &fx,
        &admin,
        Method::POST,
        "/api/map/aliases",
        Some(new_alias(&fx, &entity, "fine")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["id"].as_i64().expect("id");
    let (status, body) = put_alias(
        &fx,
        &admin,
        id,
        json!({ "action": "correct", "selector": "ok\r\nforged" }),
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_input"))
    );
}

async fn put_relation(fx: &Fx, who: &Who, id: i64, body: Value) -> (StatusCode, Value) {
    send(
        fx,
        who,
        Method::PUT,
        &format!("/api/map/relations/{id}"),
        Some(body),
    )
    .await
}

async fn seed_relation(fx: &Fx) -> i64 {
    let marker = Uuid::new_v4().simple().to_string();
    let from = format!("from-{marker}");
    let to = format!("to-{marker}");
    let mut conn = fx.state.pool.acquire().await.expect("connection");
    let new = basile_store::relations::NewRelation {
        from: (&from, basile_domain::memory::EntityKind::App),
        kind: basile_domain::memory::RelationKind::RunsIn,
        to: (&to, basile_domain::memory::EntityKind::Namespace),
        signal: basile_domain::memory::Signal::Human,
        support: 1,
        evidence_id: None,
        origin: "learned",
    };
    match basile_store::relations::record(&mut conn, new)
        .await
        .expect("record")
    {
        basile_store::relations::Recorded::Created(id) => id,
        _ => panic!("expected created relation"),
    }
}

#[tokio::test]
async fn overview_lists_relations() {
    let (fx, _) = fx(|_| vec![json!({ "content": "done" })]).await;
    let id = seed_relation(&fx).await;
    let admin = admin(&fx).await;
    let (status, body) = send(&fx, &admin, Method::GET, "/api/map", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let relations = body["relations"].as_array().expect("relations");
    let relation = relations
        .iter()
        .find(|r| r["id"].as_i64() == Some(id))
        .expect("relation");
    assert_eq!(relation["kind"], "runs_in");
    assert_eq!(relation["status"], "proposed");
    assert_eq!(relation["signal"], "human");
}

#[tokio::test]
async fn relation_update_requires_manage_platform() {
    let (fx, _) = fx(|_| vec![json!({ "content": "done" })]).await;
    let id = seed_relation(&fx).await;
    let (user, _) = member(&fx, TeamRole::Operator).await;
    let (status, _) = put_relation(&fx, &user, id, json!({ "action": "confirm" })).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn relation_confirm_reject_correct_audited() {
    let (fx, _) = fx(|_| vec![json!({ "content": "done" })]).await;
    let id = seed_relation(&fx).await;
    let admin = admin(&fx).await;
    let (status, _) = put_relation(&fx, &admin, id, json!({ "action": "confirm" })).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, kind, origin): (String, String, String) =
        sqlx::query_as("SELECT status, kind, origin FROM entity_relation WHERE id = $1")
            .bind(id)
            .fetch_one(&fx.state.pool)
            .await
            .expect("relation");
    assert_eq!(
        (status, kind, origin),
        ("confirmed".into(), "runs_in".into(), "learned".into())
    );

    let (status, _) = put_relation(
        &fx,
        &admin,
        id,
        json!({ "action": "correct", "kind": "named_by" }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, kind, origin): (String, String, String) =
        sqlx::query_as("SELECT status, kind, origin FROM entity_relation WHERE id = $1")
            .bind(id)
            .fetch_one(&fx.state.pool)
            .await
            .expect("relation");
    assert_eq!(
        (status, kind, origin),
        ("confirmed".into(), "named_by".into(), "manual".into())
    );

    let (status, _) = put_relation(
        &fx,
        &admin,
        id,
        json!({ "action": "correct", "kind": "bogus" }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = put_relation(&fx, &admin, id, json!({ "action": "reject" })).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let status: String = sqlx::query_scalar("SELECT status FROM entity_relation WHERE id = $1")
        .bind(id)
        .fetch_one(&fx.state.pool)
        .await
        .expect("relation");
    assert_eq!(status, "rejected");

    let audited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_event WHERE action = 'map.relation_updated' AND target = $1",
    )
    .bind(id.to_string())
    .fetch_one(&fx.state.pool)
    .await
    .expect("audit count");
    assert_eq!(audited, 3);
}

#[tokio::test]
async fn relation_update_unknown_id_404() {
    let (fx, _) = fx(|_| vec![json!({ "content": "done" })]).await;
    let admin = admin(&fx).await;
    let (status, _) = put_relation(&fx, &admin, i64::MAX, json!({ "action": "confirm" })).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn discovery_proposes_a_label_pending_a_human() {
    let marker = Uuid::new_v4().simple().to_string();
    let value = format!("checkout-{marker}");
    let propose_value = value.clone();

    let (fx, _) = fx(move |src| {
        vec![
            calls(vec![call(
                "c1",
                &format!("{src}__query"),
                &json!({ "q": "x" }),
            )]),
            calls(vec![call(
                "m1",
                "propose_label",
                &json!({
                    "source": src,
                    "target": "deploy/checkout",
                    "key": "app",
                    "value": propose_value,
                    "reason": "logs name it checkout",
                    "evidence_id": "{E}"
                }),
            )]),
            json!({ "content": "done" }),
        ]
    })
    .await;

    let (case_id, run_id) = start(&fx, &[&fx.source]).await;
    run::execute(&fx.state.precinct(), run_id)
        .await
        .expect("run");

    let answer = memory_answer(&steps(&fx, run_id).await);
    assert!(answer.get("recorded").is_some(), "{answer}");

    let mut conn = fx.state.pool.acquire().await.expect("connection");
    let proposals =
        basile_store::proposals::list(&mut conn, &[], true, Some("pending"), Some(case_id), 10)
            .await
            .expect("proposals");

    assert_eq!(proposals.len(), 1, "{proposals:?}");
    let proposal = &proposals[0];
    assert_eq!(proposal.kind, "label_suggestion");
    assert_eq!(proposal.team_id, None);
    assert_eq!(proposal.run_id, Some(run_id));
    assert_eq!(proposal.payload["value"], serde_json::Value::String(value));
    assert_eq!(proposal.justification.len(), 1);
}

#[tokio::test]
async fn label_proposal_must_appear_in_its_evidence() {
    let marker = Uuid::new_v4().simple().to_string();
    let target = format!("deploy/absent-{marker}");
    let value = format!("checkout-{marker}");

    let (fx, _) = fx(move |src| {
        vec![
            calls(vec![call(
                "c1",
                &format!("{src}__query"),
                &json!({ "q": "x" }),
            )]),
            calls(vec![call(
                "m1",
                "propose_label",
                &json!({
                    "source": src,
                    "target": target,
                    "key": "app",
                    "value": value,
                    "reason": "logs name it checkout",
                    "evidence_id": "{E}"
                }),
            )]),
            json!({ "content": "done" }),
        ]
    })
    .await;

    let (case_id, run_id) = start(&fx, &[&fx.source]).await;
    run::execute(&fx.state.precinct(), run_id)
        .await
        .expect("run");

    let answer = memory_answer(&steps(&fx, run_id).await);
    assert_eq!(
        answer["refused"], "the evidence does not mention it",
        "{answer}"
    );

    let mut conn = fx.state.pool.acquire().await.expect("connection");
    let proposals =
        basile_store::proposals::list(&mut conn, &[], true, Some("pending"), Some(case_id), 10)
            .await
            .expect("proposals");

    assert!(proposals.is_empty(), "{proposals:?}");
}

async fn seed_alias(fx: &Fx, source: &str, status: &str, selector: &str) -> i64 {
    let mut conn = fx.state.pool.acquire().await.expect("connection");
    let entity = format!("e-{}", Uuid::new_v4().simple());
    map::store_alias(
        &mut conn,
        &entity,
        "service",
        source,
        selector,
        "discovered",
        status,
        None,
    )
    .await
    .expect("alias")
    .alias_id
}

async fn status_of(fx: &Fx, id: i64) -> String {
    sqlx::query_scalar("SELECT status FROM entity_alias WHERE id = $1")
        .bind(id)
        .fetch_one(&fx.state.pool)
        .await
        .expect("status")
}

#[tokio::test]
async fn pending_counts_proposed_entries_per_source() {
    let (fx, down) = fx(|_| vec![json!({ "content": "done" })]).await;
    let admin = admin(&fx).await;
    seed_alias(&fx, &fx.source, "proposed", "app=a1").await;
    seed_alias(&fx, &fx.source, "proposed", "app=a2").await;
    seed_alias(&fx, &fx.source, "confirmed", "app=a3").await;
    seed_alias(&fx, &fx.source, "rejected", "app=a4").await;
    let mut conn = fx.state.pool.acquire().await.expect("connection");
    map::propose_note(&mut conn, &fx.source, "use labels")
        .await
        .expect("note");
    drop(conn);
    let (status, body) = send(&fx, &admin, Method::GET, "/api/map/pending", None).await;
    assert_eq!(status, StatusCode::OK);
    let listed = body["sources"].as_array().expect("sources");
    let own = listed
        .iter()
        .find(|s| s["source"] == fx.source.as_str())
        .expect("own source");
    assert_eq!(own["aliases"], 2);
    assert_eq!(own["note"], true);
    assert_eq!(own["name"], "Up");
    assert!(listed.iter().all(|s| s["source"] != down.as_str()));
    let sum: i64 = listed
        .iter()
        .map(|s| s["aliases"].as_i64().unwrap() + i64::from(s["note"].as_bool().unwrap()))
        .sum();
    assert_eq!(
        body["total"].as_i64().unwrap(),
        sum + body["relations"].as_i64().unwrap()
    );
}

#[tokio::test]
async fn bulk_confirm_touches_only_proposed_aliases_of_the_source() {
    let (fx, _) = fx(|_| vec![json!({ "content": "done" })]).await;
    let admin = admin(&fx).await;
    let other = format!("s{}", Uuid::new_v4().simple());
    let one = seed_alias(&fx, &fx.source, "proposed", "app=b1").await;
    let two = seed_alias(&fx, &fx.source, "proposed", "app=b2").await;
    let rejected = seed_alias(&fx, &fx.source, "rejected", "app=b3").await;
    let foreign = seed_alias(&fx, &other, "proposed", "app=b4").await;
    let (status, body) = send(
        &fx,
        &admin,
        Method::POST,
        "/api/map/aliases/confirm",
        Some(json!({ "source": fx.source, "ids": [one, rejected, foreign, 0] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "confirmed": 1 }));
    assert_eq!(status_of(&fx, one).await, "confirmed");
    assert_eq!(status_of(&fx, two).await, "proposed");
    assert_eq!(status_of(&fx, rejected).await, "rejected");
    assert_eq!(status_of(&fx, foreign).await, "proposed");
    let details: Value = sqlx::query_scalar(
        "SELECT details FROM audit_event WHERE action = 'map.alias_updated' AND target = $1",
    )
    .bind(&fx.source)
    .fetch_one(&fx.state.pool)
    .await
    .expect("audit row");
    assert_eq!(
        details,
        json!({ "source": fx.source, "action": "confirm_many", "count": 1 })
    );
}

#[tokio::test]
async fn bulk_confirm_refuses_bad_batches() {
    let (fx, _) = fx(|_| vec![json!({ "content": "done" })]).await;
    let admin = admin(&fx).await;
    let too_many: Vec<i64> = (1..=501).collect();
    for body in [
        json!({ "source": fx.source, "ids": [] }),
        json!({ "source": fx.source, "ids": too_many }),
        json!({ "source": fx.source, "ids": ["x"] }),
        json!({ "source": "unknown-source", "ids": [1] }),
        json!({ "ids": [1] }),
    ] {
        let (status, _) = send(
            &fx,
            &admin,
            Method::POST,
            "/api/map/aliases/confirm",
            Some(body),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn pending_and_bulk_confirm_need_manage_platform() {
    let (fx, _) = fx(|_| vec![json!({ "content": "done" })]).await;
    let (user, _) = member(&fx, TeamRole::Operator).await;
    let (status, _) = send(&fx, &user, Method::GET, "/api/map/pending", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = send(
        &fx,
        &user,
        Method::POST,
        "/api/map/aliases/confirm",
        Some(json!({ "source": fx.source, "ids": [1] })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

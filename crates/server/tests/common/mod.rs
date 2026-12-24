#![allow(dead_code)]
// Each test binary uses only a subset of these helpers.

use axum::body::Body;
use axum::http::{HeaderMap, Request};
use axum::response::Response;
use basile_connectors::llm::{Llm, LlmConfig};
use basile_connectors::mcp::McpServer;
use basile_domain::{Access, Membership, TeamRole};
use basile_server::config::{AuthSources, Config, LlmTuning};
use basile_server::model::LlmSlot;
use basile_server::tools::Registry;
use basile_server::{AppState, app};
use basile_store::{sessions, users};
use http_body_util::BodyExt;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

pub fn test_config(database_url: String) -> Config {
    Config {
        database_url,
        bind_addr: "127.0.0.1:0".to_string(),
        metrics_addr: None,
        public_url: "http://localhost".to_string(),
        session_ttl: time::Duration::hours(1),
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
        llm_tuning: LlmTuning::default(),
        mcp_file: None,
        secrets: Some(
            basile_store::secret_box::SecretBox::from_base64(
                "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=",
            )
            .expect("test key"),
        ),
        agent_workers: 0,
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
    let pool = basile_store::connect(&database_url)
        .await
        .expect("connect to test database");

    let mut config = test_config(database_url);
    mutate_config(&mut config);

    let mut state = AppState {
        pool,
        config: Arc::new(config),
        oidc: None,
        tools: Arc::new(Registry::new(Vec::new()).expect("empty registry")),
        llm: LlmSlot::default(),
        mcp: Arc::new(basile_connectors::mcp::Registry::new(Vec::new())),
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
            state.llm = LlmSlot::new(llm.map(|llm_config| Arc::new(Llm::new(llm_config))));
            state.mcp = Arc::new(basile_connectors::mcp::Registry::new(mcp));
        },
    )
    .await
}

/// Session for a user holding `role` in a fresh team; "admin" means platform admin, "" means no access.
pub async fn login(
    state: &AppState,
    roles: &[&str],
    ttl: time::Duration,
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
    ttl: time::Duration,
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

/// A fake MCP server over streamable HTTP that answers with plain JSON: initialize, the
/// initialized notification, tools/list and tools/call. `results` maps a tool name, or
/// `<tool>|<needle>` matched against the call's arguments (first in key order), to the text
/// its call returns (a JSON string value) or, for any other value, to its serialized form.
/// Returns the URL and a counter of `tools/call` requests.
pub async fn start_fake_mcp(
    tools: serde_json::Value,
    results: HashMap<String, serde_json::Value>,
) -> (String, Arc<AtomicUsize>) {
    start_fake_mcp_with(tools, results, None).await
}

/// Awaited by the fake MCP server after it counts a `tools/call`, before it answers.
pub type OnCall = Arc<dyn Fn() -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// Like [`start_fake_mcp`], with a hook that runs on every `tools/call`.
pub async fn start_fake_mcp_with(
    tools: serde_json::Value,
    results: HashMap<String, serde_json::Value>,
    on_call: Option<OnCall>,
) -> (String, Arc<AtomicUsize>) {
    use serde_json::{Value, json};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake MCP listener");
    let addr = listener.local_addr().expect("fake MCP address");
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let handler = move |axum::Json(req): axum::Json<Value>| {
        let tools = tools.clone();
        let results = results.clone();
        let counter = counter.clone();
        let on_call = on_call.clone();
        async move {
            let Some(id) = req.get("id").cloned() else {
                return (axum::http::StatusCode::ACCEPTED, axum::Json(Value::Null));
            };
            let result = match req["method"].as_str() {
                Some("initialize") => json!({
                    "protocolVersion": req["params"]["protocolVersion"],
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "fake", "version": "0" },
                }),
                Some("tools/call") => {
                    counter.fetch_add(1, Ordering::SeqCst);
                    if let Some(hook) = &on_call {
                        hook().await;
                    }
                    // A `<tool>|<needle>` key wins when the call's arguments contain the needle.
                    let name = req["params"]["name"].as_str().unwrap_or("");
                    let arguments = req["params"]["arguments"].to_string();
                    let mut keyed: Vec<&String> = results
                        .keys()
                        .filter(|key| {
                            key.split_once('|').is_some_and(|(tool, needle)| {
                                tool == name && arguments.contains(needle)
                            })
                        })
                        .collect();
                    keyed.sort();
                    let text = match keyed
                        .first()
                        .map_or_else(|| results.get(name), |k| results.get(*k))
                    {
                        Some(Value::String(text)) => text.clone(),
                        Some(other) => other.to_string(),
                        None => "no result scripted".to_string(),
                    };
                    // A scripted "RPCERROR:" prefix answers as a protocol error.
                    if let Some(message) = text.strip_prefix("RPCERROR:") {
                        let error = json!({ "code": -32602, "message": message.trim() });
                        return (
                            axum::http::StatusCode::OK,
                            axum::Json(json!({ "jsonrpc": "2.0", "id": id, "error": error })),
                        );
                    }
                    // A scripted "ERROR:" prefix answers as a failed tool, as MCP servers report one.
                    match text.strip_prefix("ERROR:") {
                        Some(message) => json!({
                            "content": [{ "type": "text", "text": message.trim() }],
                            "isError": true,
                        }),
                        None => {
                            json!({ "content": [{ "type": "text", "text": text }], "isError": false })
                        }
                    }
                }
                _ => json!({ "tools": tools }),
            };
            (
                axum::http::StatusCode::OK,
                axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })),
            )
        }
    };
    let router = axum::Router::new().route("/mcp", axum::routing::post(handler));
    tokio::spawn(axum::serve(listener, router).into_future());
    (format!("http://{addr}/mcp"), calls)
}

/// A fake `OpenAI`-compatible gateway that answers each chat request with the next scripted
/// completion (the last one repeats), as the SSE stream the real gateway sends. A completion is
/// `{"content": "...", "tool_calls": [{"id", "name", "arguments": "<json text>"}]}`; both keys
/// are optional, and `{E}` in the content or the arguments stands for the newest evidence id the request mentions;
/// `{L}` in the arguments stands for the newest lead id.
/// Returns the base URL (ending in `/v1`) and every request body received.
pub async fn start_scripted_llm(
    responses: Vec<serde_json::Value>,
) -> (String, Arc<Mutex<Vec<serde_json::Value>>>) {
    use serde_json::{Value, json};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake LLM listener");
    let addr = listener.local_addr().expect("fake LLM address");
    let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let recorded = requests.clone();
    let handler = move |axum::Json(body): axum::Json<Value>| {
        let recorded = recorded.clone();
        let responses = responses.clone();
        async move {
            // Evidence ids come from the database, so a script cannot know them: `{E}` in the
            // content becomes the id of the newest "Evidence E-<id>" in the request.
            let newest_evidence = body.to_string().rfind("Evidence E-").map(|at| {
                let text = body.to_string();
                text[at + "Evidence E-".len()..]
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
            });
            // Likewise `{L}` in the arguments becomes the newest lead line's id ("- L-<id> [").
            let newest_lead = body.to_string().rfind("- L-").map(|at| {
                let text = body.to_string();
                text[at + "- L-".len()..]
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
            });
            let index = {
                let mut seen = recorded.lock().expect("requests lock");
                seen.push(body);
                seen.len() - 1
            };
            let scripted = &responses[index.min(responses.len() - 1)];
            let evidence_id = newest_evidence.as_deref().unwrap_or("0");
            let tool_calls: Vec<Value> = scripted["tool_calls"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .map(|(i, call)| {
                    json!({
                        "index": i,
                        "id": call["id"],
                        "type": "function",
                        "function": {
                            "name": call["name"],
                            "arguments": call["arguments"]
                                .as_str()
                                .map(|a| {
                                    a.replace("{E}", evidence_id)
                                        .replace("{L}", newest_lead.as_deref().unwrap_or("0"))
                                }),
                        },
                    })
                })
                .collect();
            let first = json!({ "choices": [{ "index": 0, "delta": {
                "role": "assistant",
                "content": scripted["content"]
                    .as_str()
                    .unwrap_or("")
                    .replace("{E}", newest_evidence.as_deref().unwrap_or("0")),
                "tool_calls": tool_calls,
            }}]});
            let reason = scripted["finish_reason"].as_str().unwrap_or("stop");
            let finish =
                json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": reason }] });
            // A response may carry its own `usage` to script token counts.
            let usage = json!({ "choices": [], "usage": if scripted["usage"].is_object() {
                scripted["usage"].clone()
            } else {
                json!({
                    "prompt_tokens": 11,
                    "completion_tokens": 7,
                    "prompt_tokens_details": { "cached_tokens": 5 },
                })
            }});
            // A response may carry a `status` to script a refusal by the gateway.
            let status = scripted["status"].as_u64().unwrap_or(200);
            (
                axum::http::StatusCode::from_u16(status as u16).expect("status"),
                [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                format!("data: {first}\n\ndata: {finish}\n\ndata: {usage}\n\ndata: [DONE]\n\n"),
            )
        }
    };
    let router = axum::Router::new().route("/v1/chat/completions", axum::routing::post(handler));
    tokio::spawn(axum::serve(listener, router).into_future());
    (format!("http://{addr}/v1"), requests)
}

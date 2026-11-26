mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use basile_domain::Access;
use basile_server::AppState;
use common::*;
use serde_json::{Value, json};
use uuid::Uuid;

struct Who {
    cookie: String,
    csrf: String,
}

async fn state() -> AppState {
    let file_servers = basile_connectors::mcp::from_yaml(
        "servers:\n  - id: filed\n    name: Filed\n    url: http://127.0.0.1:9/mcp\n",
        |_| None,
    )
    .expect("servers");
    state_with_llm_mcp(None, file_servers).await
}

async fn who(state: &AppState, access: Access) -> Who {
    let (_, cookie, csrf) = login_with(state, &access, chrono::Duration::hours(1)).await;
    Who { cookie, csrf }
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

#[tokio::test]
async fn non_admin_is_forbidden() {
    let state = state().await;
    let user = who(
        &state,
        Access {
            platform_admin: false,
            memberships: vec![],
        },
    )
    .await;

    let (status, _) = send(&state, &user, Method::GET, "/api/mcp-servers", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = send(&state, &user, Method::GET, "/api/catalogue", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let form = r#"{"id":"denied","name":"Denied","url":"http://127.0.0.1:9/mcp"}"#;
    let (status, _) = send(&state, &user, Method::POST, "/api/mcp-servers", Some(form)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn admin_creates_lists_updates_and_deletes_a_server() {
    let state = state().await;
    let admin = admin(&state).await;
    let id = format!("s-{}", &Uuid::new_v4().simple().to_string()[..10]);

    let body = json!({
        "id": id,
        "name": "Grafana",
        "url": "http://127.0.0.1:9/mcp",
        "api_key": "s3cret-value"
    })
    .to_string();
    let (status, value) = send(
        &state,
        &admin,
        Method::POST,
        "/api/mcp-servers",
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(value["api_key_configured"], true);
    assert_eq!(value["source"], "database");
    assert!(state.mcp.snapshot().iter().any(|s| s.id == id));

    let (status, list) = send(&state, &admin, Method::GET, "/api/mcp-servers", None).await;
    assert_eq!(status, StatusCode::OK);
    let list_str = list.to_string();
    assert!(!list_str.contains("s3cret-value"));
    let filed = list
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == "filed")
        .unwrap();
    assert_eq!(filed["source"], "file");
    assert_eq!(filed["kind"], "mcp");
    let created = list
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == id)
        .unwrap();
    assert_eq!(created["source"], "database");
    assert_eq!(created["kind"], "mcp");

    let edit = json!({
        "name": "Renamed",
        "url": "http://127.0.0.1:9/mcp",
        "api_key": ""
    })
    .to_string();
    let (status, _) = send(
        &state,
        &admin,
        Method::PUT,
        &format!("/api/mcp-servers/{id}"),
        Some(&edit),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, list) = send(&state, &admin, Method::GET, "/api/mcp-servers", None).await;
    assert_eq!(status, StatusCode::OK);
    let updated = list
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == id)
        .unwrap();
    assert_eq!(updated["name"], "Renamed");
    assert_eq!(updated["api_key_configured"], false);

    let (status, _) = send(
        &state,
        &admin,
        Method::DELETE,
        &format!("/api/mcp-servers/{id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!state.mcp.snapshot().iter().any(|s| s.id == id));

    let (status, _) = send(
        &state,
        &admin,
        Method::DELETE,
        &format!("/api/mcp-servers/{id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn stored_key_is_sealed() {
    let state = state().await;
    let admin = admin(&state).await;
    let id = format!("s-{}", &Uuid::new_v4().simple().to_string()[..10]);

    let body = json!({
        "id": id,
        "name": "Grafana",
        "url": "http://127.0.0.1:9/mcp",
        "api_key": "s3cret-value"
    })
    .to_string();
    let (status, _) = send(
        &state,
        &admin,
        Method::POST,
        "/api/mcp-servers",
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let mut conn = state.pool.acquire().await.expect("connection");
    let key: Vec<u8> = sqlx::query_scalar("SELECT api_key FROM mcp_server WHERE id = $1")
        .bind(&id)
        .fetch_one(&mut *conn)
        .await
        .expect("key");
    let secret = "s3cret-value".as_bytes();
    assert!(!key.windows(secret.len()).any(|window| window == secret));
}

#[tokio::test]
async fn audit_never_carries_the_key() {
    let state = state().await;
    let admin = admin(&state).await;
    let id = format!("s-{}", &Uuid::new_v4().simple().to_string()[..10]);

    let body = json!({
        "id": id,
        "name": "Grafana",
        "url": "http://127.0.0.1:9/mcp",
        "api_key": "s3cret-value"
    })
    .to_string();
    let (status, _) = send(
        &state,
        &admin,
        Method::POST,
        "/api/mcp-servers",
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let mut conn = state.pool.acquire().await.expect("connection");
    let details: Vec<String> =
        sqlx::query_scalar("SELECT details::text FROM audit_event WHERE target = $1")
            .bind(&id)
            .fetch_all(&mut *conn)
            .await
            .expect("audit");
    assert!(!details.is_empty());
    assert!(!details.iter().any(|d| d.contains("s3cret-value")));
}

#[tokio::test]
async fn invalid_input_is_refused() {
    let state = state().await;
    let admin = admin(&state).await;

    let body = json!({
        "id": "Bad_Id",
        "name": "Grafana",
        "url": "http://127.0.0.1:9/mcp"
    })
    .to_string();
    let (status, value) = send(
        &state,
        &admin,
        Method::POST,
        "/api/mcp-servers",
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(value, json!({ "error": "invalid_input" }));

    let body = json!({
        "id": "s-valid",
        "name": "Grafana",
        "url": "ftp://x"
    })
    .to_string();
    let (status, value) = send(
        &state,
        &admin,
        Method::POST,
        "/api/mcp-servers",
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(value, json!({ "error": "invalid_input" }));

    let body = json!({
        "id": "s-valid",
        "name": "  ",
        "url": "http://127.0.0.1:9/mcp"
    })
    .to_string();
    let (status, value) = send(
        &state,
        &admin,
        Method::POST,
        "/api/mcp-servers",
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(value, json!({ "error": "invalid_input" }));

    let id = format!("s-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let body = json!({
        "id": id,
        "name": "Grafana",
        "url": "http://127.0.0.1:9/mcp",
        "api_key": "a\nb"
    })
    .to_string();
    let (status, value) = send(
        &state,
        &admin,
        Method::POST,
        "/api/mcp-servers",
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(value, json!({ "error": "invalid_input" }));
}

#[tokio::test]
async fn file_server_ids_are_reserved() {
    let state = state().await;
    let admin = admin(&state).await;

    let body = json!({
        "id": "filed",
        "name": "Grafana",
        "url": "http://127.0.0.1:9/mcp"
    })
    .to_string();
    let (status, value) = send(
        &state,
        &admin,
        Method::POST,
        "/api/mcp-servers",
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(value, json!({ "error": "already_exists" }));

    let body = json!({
        "name": "Grafana",
        "url": "http://127.0.0.1:9/mcp"
    })
    .to_string();
    let (status, value) = send(
        &state,
        &admin,
        Method::PUT,
        "/api/mcp-servers/filed",
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(value, json!({ "error": "declared_in_file" }));

    let (status, value) = send(
        &state,
        &admin,
        Method::DELETE,
        "/api/mcp-servers/filed",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(value, json!({ "error": "declared_in_file" }));
}

#[tokio::test]
async fn duplicate_id_conflicts() {
    let state = state().await;
    let admin = admin(&state).await;
    let id = format!("s-{}", &Uuid::new_v4().simple().to_string()[..10]);

    let body = json!({
        "id": id,
        "name": "Grafana",
        "url": "http://127.0.0.1:9/mcp"
    })
    .to_string();
    let (status, _) = send(
        &state,
        &admin,
        Method::POST,
        "/api/mcp-servers",
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, value) = send(
        &state,
        &admin,
        Method::POST,
        "/api/mcp-servers",
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(value, json!({ "error": "already_exists" }));
}

#[tokio::test]
async fn test_reports_an_unreachable_server() {
    let state = state().await;
    let admin = admin(&state).await;

    let body = json!({ "url": "http://127.0.0.1:9/mcp" }).to_string();
    let (status, value) = send(
        &state,
        &admin,
        Method::POST,
        "/api/mcp-servers/test",
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(value["ok"], false);
    assert!(value["error"].is_string());

    let body = json!({ "id": "nope" }).to_string();
    let (status, _) = send(
        &state,
        &admin,
        Method::POST,
        "/api/mcp-servers/test",
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, value) = send(
        &state,
        &admin,
        Method::POST,
        "/api/mcp-servers/test",
        Some("{}"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(value, json!({ "error": "invalid_input" }));
}

#[tokio::test]
async fn admin_adds_a_rest_source() {
    let state = state().await;
    let admin = admin(&state).await;
    let id = format!("r-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let rest = json!({
        "auth": "geniekey",
        "tools": [{
            "name": "list_alerts",
            "path": "/v2/alerts",
            "params": [{ "name": "query" }]
        }]
    });

    let body = json!({ "id": id, "name": "Opsgenie", "url": "http://127.0.0.1:9", "rest": rest });
    let (status, _) = send(
        &state,
        &admin,
        Method::POST,
        "/api/mcp-servers",
        Some(&body.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (_, list) = send(&state, &admin, Method::GET, "/api/mcp-servers", None).await;
    let row = list
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == id)
        .unwrap();
    assert_eq!(row["kind"], "rest");
    assert_eq!(row["rest"]["auth"], "geniekey");
    assert_eq!(row["rest"]["tools"][0]["path"], "/v2/alerts");
    let loaded = state.mcp.snapshot();
    let server = loaded.iter().find(|s| s.id == id).expect("loaded");
    assert!(server.is_rest());
}

#[tokio::test]
async fn rest_source_with_a_bad_path_is_refused() {
    let state = state().await;
    let admin = admin(&state).await;
    for path in [
        "/v2/../admin",
        "//evil.example/x",
        "/v2/alerts?all=1",
        "v2/alerts",
    ] {
        let body = json!({
            "id": format!("r-{}", &Uuid::new_v4().simple().to_string()[..10]),
            "name": "Bad",
            "url": "http://127.0.0.1:9",
            "rest": { "tools": [{ "name": "list", "path": path }] }
        });
        let (status, _) = send(
            &state,
            &admin,
            Method::POST,
            "/api/mcp-servers",
            Some(&body.to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");

        let test = json!({ "url": "http://127.0.0.1:9", "rest": body["rest"] });
        let (status, _) = send(
            &state,
            &admin,
            Method::POST,
            "/api/mcp-servers/test",
            Some(&test.to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "test {path}");
    }
}

#[tokio::test]
async fn admin_enables_a_catalogue_entry_through_the_create_route() {
    let state = state().await;
    let admin = admin(&state).await;

    let (status, catalogue) = send(&state, &admin, Method::GET, "/api/catalogue", None).await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = catalogue
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["opsgenie", "argocd", "azure"]);

    let opsgenie = &catalogue[0];
    let id = format!("og-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let body = json!({
        "id": id,
        "name": opsgenie["name"],
        "url": "http://127.0.0.1:9",
        "rest": opsgenie["rest"],
        "api_key": "genie-s3cret"
    })
    .to_string();
    let (status, value) = send(
        &state,
        &admin,
        Method::POST,
        "/api/mcp-servers",
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    assert_eq!(value["kind"], "rest");
    assert!(!value.to_string().contains("genie-s3cret"));

    // An Azure entry needs the operator's tenant and client id; the shipped empty ones are refused.
    let azure = &catalogue[2];
    let body = json!({
        "id": format!("az-{}", &Uuid::new_v4().simple().to_string()[..10]),
        "name": azure["name"],
        "url": "http://127.0.0.1:9",
        "rest": azure["rest"],
    })
    .to_string();
    let (status, _) = send(
        &state,
        &admin,
        Method::POST,
        "/api/mcp-servers",
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

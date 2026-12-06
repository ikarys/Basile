mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use basile_domain::Access;
use basile_domain::headers::Header;
use basile_server::AppState;
use common::*;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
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
    let (_, cookie, csrf) = login_with(state, &access, time::Duration::hours(1)).await;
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
        "headers": [{ "name": "Authorization", "value": "Bearer s3cret-value" }]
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
    let created = list
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == id)
        .unwrap();
    assert_eq!(created["source"], "database");
    assert_eq!(created["header_names"], json!(["Authorization"]));

    let edit = json!({
        "name": "Renamed",
        "url": "http://127.0.0.1:9/mcp",
        "headers": []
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
    assert_eq!(updated["header_names"], json!([]));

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
async fn stored_headers_are_sealed() {
    let state = state().await;
    let admin = admin(&state).await;
    let id = format!("s-{}", &Uuid::new_v4().simple().to_string()[..10]);

    let body = json!({
        "id": id,
        "name": "Grafana",
        "url": "http://127.0.0.1:9/mcp",
        "headers": [{ "name": "Authorization", "value": "s3cret-value" }]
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
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT headers FROM mcp_server WHERE id = $1")
        .bind(&id)
        .fetch_one(&mut *conn)
        .await
        .expect("headers");
    let secret = "s3cret-value".as_bytes();
    assert!(!sealed.windows(secret.len()).any(|window| window == secret));
}

#[tokio::test]
async fn audit_never_carries_header_values() {
    let state = state().await;
    let admin = admin(&state).await;
    let id = format!("s-{}", &Uuid::new_v4().simple().to_string()[..10]);

    let body = json!({
        "id": id,
        "name": "Grafana",
        "url": "http://127.0.0.1:9/mcp",
        "headers": [{ "name": "Authorization", "value": "s3cret-value" }]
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
        "headers": [{ "name": "X-Test", "value": "a\nb" }]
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
    assert_eq!(value, json!({ "error": "header_value_invalid" }));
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
async fn catalogue_lists_entries() {
    let state = state().await;
    let admin = admin(&state).await;

    let (status, catalogue) = send(&state, &admin, Method::GET, "/api/catalogue", None).await;
    assert_eq!(status, StatusCode::OK);
    let entries = catalogue.as_array().expect("array");
    let gitlab = entries
        .iter()
        .find(|entry| entry["id"] == "gitlab")
        .expect("gitlab entry");
    assert_eq!(gitlab["headers"][0]["name"], "Private-Token");
}

#[tokio::test]
async fn legacy_key_becomes_bearer_header() {
    let state = state().await;
    let admin = admin(&state).await;
    let id = format!("s-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let secrets = state.config.secrets.as_ref().unwrap();

    let body = json!({
        "id": id,
        "name": "Legacy",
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

    let sealed_key = secrets.seal(&id, "legacy-token");
    let mut conn = state.pool.acquire().await.expect("connection");
    sqlx::query("UPDATE mcp_server SET api_key = $2 WHERE id = $1")
        .bind(&id)
        .bind(&sealed_key)
        .execute(&mut *conn)
        .await
        .expect("update");

    let converted = basile_store::mcp_servers::convert_legacy_keys(&mut conn, secrets)
        .await
        .expect("convert");
    assert!(converted >= 1);

    let api_key: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT api_key FROM mcp_server WHERE id = $1")
            .bind(&id)
            .fetch_one(&mut *conn)
            .await
            .expect("api_key");
    assert!(api_key.is_none());
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT headers FROM mcp_server WHERE id = $1")
        .bind(&id)
        .fetch_one(&mut *conn)
        .await
        .expect("headers");
    let headers = basile_store::mcp_servers::open_headers(secrets, &id, &sealed).expect("open");
    assert_eq!(
        headers,
        vec![Header {
            name: "Authorization".to_string(),
            value: "Bearer legacy-token".to_string()
        }]
    );
}

#[tokio::test]
async fn headers_never_returned() {
    let state = state().await;
    let admin = admin(&state).await;
    let id = format!("s-{}", &Uuid::new_v4().simple().to_string()[..10]);

    let body = json!({
        "id": id,
        "name": "Grafana",
        "url": "http://127.0.0.1:9/mcp",
        "headers": [{ "name": "X-Api-Key", "value": "hunter2-value" }]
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

    let (status, list) = send(&state, &admin, Method::GET, "/api/mcp-servers", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!list.to_string().contains("hunter2-value"));

    let edit = json!({
        "name": "Renamed",
        "url": "http://127.0.0.1:9/mcp",
        "headers": [{ "name": "X-Api-Key", "value": "" }]
    })
    .to_string();
    let (status, updated) = send(
        &state,
        &admin,
        Method::PUT,
        &format!("/api/mcp-servers/{id}"),
        Some(&edit),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!updated.to_string().contains("hunter2-value"));
}

#[tokio::test]
async fn crlf_header_refused_on_create_and_update() {
    let state = state().await;
    let admin = admin(&state).await;
    let id = format!("s-{}", &Uuid::new_v4().simple().to_string()[..10]);

    let body = json!({
        "id": id,
        "name": "Grafana",
        "url": "http://127.0.0.1:9/mcp",
        "headers": [{ "name": "X-Test", "value": "a\r\nX-Evil: 1" }]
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
    assert_eq!(value, json!({ "error": "header_value_invalid" }));

    let body = json!({
        "id": id,
        "name": "Grafana",
        "url": "http://127.0.0.1:9/mcp",
        "headers": [{ "name": "X-Test", "value": "ok" }]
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

    let edit = json!({
        "name": "Grafana",
        "url": "http://127.0.0.1:9/mcp",
        "headers": [{ "name": "X-Test", "value": "a\r\nX-Evil: 1" }]
    })
    .to_string();
    let (status, value) = send(
        &state,
        &admin,
        Method::PUT,
        &format!("/api/mcp-servers/{id}"),
        Some(&edit),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(value, json!({ "error": "header_value_invalid" }));

    let edit = json!({
        "name": "Grafana",
        "url": "http://127.0.0.1:9/mcp",
        "headers": [{ "name": "Host", "value": "evil" }]
    })
    .to_string();
    let (status, value) = send(
        &state,
        &admin,
        Method::PUT,
        &format!("/api/mcp-servers/{id}"),
        Some(&edit),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(value, json!({ "error": "header_name_reserved" }));
}

#[tokio::test]
async fn edit_with_empty_value_keeps_header() {
    let state = state().await;
    let admin = admin(&state).await;
    let id = format!("s-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let secrets = state.config.secrets.as_ref().unwrap();

    let body = json!({
        "id": id,
        "name": "Grafana",
        "url": "http://127.0.0.1:9/mcp",
        "headers": [{ "name": "X-Api-Key", "value": "keep-me" }]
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

    let edit = json!({
        "name": "Grafana",
        "url": "http://127.0.0.1:9/mcp",
        "headers": [{ "name": "X-Api-Key", "value": "" }]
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

    let mut conn = state.pool.acquire().await.expect("connection");
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT headers FROM mcp_server WHERE id = $1")
        .bind(&id)
        .fetch_one(&mut *conn)
        .await
        .expect("headers");
    let headers = basile_store::mcp_servers::open_headers(secrets, &id, &sealed).expect("open");
    assert_eq!(
        headers,
        vec![Header {
            name: "X-Api-Key".to_string(),
            value: "keep-me".to_string()
        }]
    );
}

#[tokio::test]
async fn renamed_header_with_empty_value_refused() {
    let state = state().await;
    let admin = admin(&state).await;
    let id = format!("s-{}", &Uuid::new_v4().simple().to_string()[..10]);

    let body = json!({
        "id": id,
        "name": "Grafana",
        "url": "http://127.0.0.1:9/mcp",
        "headers": [{ "name": "X-Api-Key", "value": "v" }]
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

    let edit = json!({
        "name": "Grafana",
        "url": "http://127.0.0.1:9/mcp",
        "headers": [{ "name": "X-Other", "value": "" }]
    })
    .to_string();
    let (status, value) = send(
        &state,
        &admin,
        Method::PUT,
        &format!("/api/mcp-servers/{id}"),
        Some(&edit),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(value, json!({ "error": "header_value_required" }));
}

#[tokio::test]
async fn headers_without_secrets_key_refused() {
    let state = state_with(|config| config.secrets = None, |_| {}).await;
    let admin = admin(&state).await;
    let id = format!("s-{}", &Uuid::new_v4().simple().to_string()[..10]);

    let body = json!({
        "id": id,
        "name": "Grafana",
        "url": "http://127.0.0.1:9/mcp",
        "headers": [{ "name": "X-Api-Key", "value": "v" }]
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
    assert_eq!(value, json!({ "error": "secrets_key_missing" }));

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
}

#[tokio::test]
async fn sealed_headers_do_not_open_on_another_row() {
    let state = state().await;
    let secrets = state.config.secrets.as_ref().unwrap();
    let headers = vec![Header {
        name: "X-Api-Key".to_string(),
        value: "v".to_string(),
    }];
    let sealed = basile_store::mcp_servers::seal_headers(secrets, "row-a", &headers);
    assert!(basile_store::mcp_servers::open_headers(secrets, "row-b", &sealed).is_err());
    assert_eq!(
        basile_store::mcp_servers::open_headers(secrets, "row-a", &sealed).expect("open"),
        headers
    );
}

#[tokio::test]
async fn unopenable_headers_skip_the_server() {
    let state = state().await;
    let admin = admin(&state).await;
    let id = format!("s-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let sibling = format!("s-{}", &Uuid::new_v4().simple().to_string()[..10]);

    let body = json!({
        "id": id,
        "name": "Grafana",
        "url": "http://127.0.0.1:9/mcp",
        "headers": [{ "name": "X-Api-Key", "value": "v" }]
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

    let body = json!({
        "id": sibling,
        "name": "Sibling",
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

    let garbage: Vec<u8> = vec![
        1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
        26, 27, 28, 29, 30,
    ];
    let mut conn = state.pool.acquire().await.expect("connection");
    sqlx::query("UPDATE mcp_server SET headers = $2 WHERE id = $1")
        .bind(&id)
        .bind(&garbage)
        .execute(&mut *conn)
        .await
        .expect("update");
    drop(conn);

    basile_server::mcp_reload::reload(&state)
        .await
        .expect("reload");

    let snapshot = state.mcp.snapshot();
    assert!(!snapshot.iter().any(|s| s.id == id));
    assert!(snapshot.iter().any(|s| s.id == sibling));

    let (status, list) = send(&state, &admin, Method::GET, "/api/mcp-servers", None).await;
    assert_eq!(status, StatusCode::OK);
    let row = list
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == id)
        .unwrap();
    assert_eq!(row["headers_unreadable"], true);
}

#[tokio::test]
async fn sends_custom_headers() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    let (tx, rx) = tokio::sync::oneshot::channel::<Vec<u8>>();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut buf = vec![0u8; 8192];
        let read = socket.read(&mut buf).await.unwrap_or(0);
        buf.truncate(read);
        let _ = tx.send(buf);
        let _ = socket
            .write_all(
                b"HTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            )
            .await;
    });

    let state = state().await;
    let admin = admin(&state).await;
    let body = json!({
        "url": format!("http://{}/mcp", addr),
        "headers": [{ "name": "X-Api-Key", "value": "sent-value" }]
    })
    .to_string();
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

    let received = tokio::time::timeout(std::time::Duration::from_secs(10), rx)
        .await
        .expect("timeout")
        .expect("receive");
    let text = String::from_utf8_lossy(&received).to_lowercase();
    assert!(text.contains("x-api-key: sent-value"));
}

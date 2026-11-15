mod common;

use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use basile_connectors::llm::LlmConfig;
use common::*;
use serde_json::Value;
use std::time::Duration;

async fn start_fake_llm() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake LLM listener");
    let addr = listener.local_addr().expect("fake LLM address");

    let router = axum::Router::new()
        .route("/v1/models", get(models_handler))
        .route("/v1/chat/completions", post(chat_handler));

    tokio::spawn(axum::serve(listener, router).into_future());

    format!("http://{addr}/v1")
}

async fn models_handler() -> axum::Json<Value> {
    axum::Json(serde_json::json!({
        "object": "list",
        "data": [
            {
                "id": "fake-model",
                "object": "model"
            }
        ]
    }))
}

async fn chat_handler() -> axum::response::Response {
    let first = serde_json::json!({
        "choices": [
            {
                "index": 0,
                "delta": {
                    "role": "assistant",
                    "content": "{\"status\":\"ok\"}"
                }
            }
        ]
    });

    let second = serde_json::json!({
        "choices": [
            {
                "index": 0,
                "delta": {},
                "finish_reason": "stop"
            }
        ]
    });

    let third = serde_json::json!({
        "choices": [],
        "usage": {
            "prompt_tokens": 11,
            "completion_tokens": 7
        }
    });

    let body = format!("data: {first}\n\ndata: {second}\n\ndata: {third}\n\ndata: [DONE]\n\n");

    (
        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
        body,
    )
        .into_response()
}

#[tokio::test]
async fn connections_requires_admin() {
    let state = state_with_llm_mcp(None, Vec::new()).await;
    let (_, cookie, csrf) = login(&state, &["operator"], chrono::Duration::hours(1)).await;

    let response = request(
        state.clone(),
        get_with_cookie_and_csrf("/api/connections", &cookie, &csrf),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = request(
        state,
        get_with_cookie_and_csrf("/api/usage", &cookie, &csrf),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn connections_reports_llm_up_and_dead_mcp_down() {
    let base_url = start_fake_llm().await;
    let llm = Some(LlmConfig {
        base_url,
        api_key: None,
        model: "fake-model".to_string(),
        max_tokens: 64,
        timeout: Duration::from_secs(5),
        plan_effort: None,
    });

    let mcp = basile_connectors::mcp::from_yaml(
        "servers:\n  - id: dead\n    name: Dead\n    url: http://127.0.0.1:9/mcp\n",
        |_| None,
    )
    .expect("parse MCP servers");

    let state = state_with_llm_mcp(llm, mcp).await;
    let (_, cookie, csrf) = login(&state, &["admin"], chrono::Duration::hours(1)).await;

    let response = request(
        state.clone(),
        get_with_cookie_and_csrf("/api/connections", &cookie, &csrf),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let value = body_json(response).await;

    assert_eq!(value["llm"]["ok"], true);
    assert_eq!(value["llm"]["model_listed"], true);
    assert_eq!(value["mcp"][0]["ok"], false);

    let error = value["mcp"][0]["error"]
        .as_str()
        .expect("MCP error is a string");
    assert!(!error.is_empty());
}

#[tokio::test]
async fn connections_without_llm_reports_null() {
    let state = state_with_llm_mcp(None, Vec::new()).await;
    let (_, cookie, csrf) = login(&state, &["admin"], chrono::Duration::hours(1)).await;

    let response = request(
        state,
        get_with_cookie_and_csrf("/api/connections", &cookie, &csrf),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let value = body_json(response).await;

    assert!(value["llm"].is_null());
    assert!(value["mcp"].as_array().is_some_and(|mcp| mcp.is_empty()));
}

#[tokio::test]
async fn llm_test_requires_csrf() {
    let state = state_with_llm_mcp(None, Vec::new()).await;
    let (_, cookie, _) = login(&state, &["admin"], chrono::Duration::hours(1)).await;

    let response = request(
        state,
        post_with_cookie("/api/connections/llm-test", &cookie, None),
    )
    .await;

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn llm_test_records_usage_and_audit() {
    let base_url = start_fake_llm().await;
    let llm = Some(LlmConfig {
        base_url,
        api_key: None,
        model: "fake-model".to_string(),
        max_tokens: 64,
        timeout: Duration::from_secs(5),
        plan_effort: None,
    });

    let state = state_with_llm_mcp(llm, Vec::new()).await;
    let (subject, cookie, csrf) = login(&state, &["admin"], chrono::Duration::hours(1)).await;

    let response = request(
        state.clone(),
        post_with_cookie("/api/connections/llm-test", &cookie, Some(&csrf)),
    )
    .await;

    assert_eq!(response.status(), StatusCode::OK);

    let value = body_json(response).await;
    assert_eq!(value["ok"], true);
    assert_eq!(value["reply"]["status"], "ok");
    assert_eq!(value["prompt_tokens"], 11);

    let mut conn = state.pool.acquire().await.expect("acquire connection");

    let (prompt_tokens, completion_tokens): (i64, i64) = sqlx::query_as(
        "SELECT prompt_tokens, completion_tokens FROM usage_record WHERE actor = $1 AND tool = 'connections.llm-test'",
    )
    .bind(&subject)
    .fetch_one(&mut *conn)
    .await
    .expect("usage record");

    assert_eq!((prompt_tokens, completion_tokens), (11, 7));

    let audit_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_event WHERE actor = $1 AND action = 'llm.test' AND outcome = 'ok'",
    )
    .bind(&subject)
    .fetch_one(&mut *conn)
    .await
    .expect("audit count");

    assert_eq!(audit_count, 1);

    let response = request(
        state,
        get_with_cookie_and_csrf("/api/usage", &cookie, &csrf),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let value = body_json(response).await;
    let totals = value["totals"].as_array().expect("usage totals array");

    assert!(totals.iter().any(|total| {
        total["actor"] == subject && total["calls"].as_i64().is_some_and(|calls| calls >= 1)
    }));
}

#[tokio::test]
async fn llm_not_configured_code() {
    let state = state_with_llm_mcp(None, Vec::new()).await;
    let (_, cookie, csrf) = login(&state, &["admin"], chrono::Duration::hours(1)).await;

    let response = request(
        state,
        post_with_cookie("/api/connections/llm-test", &cookie, Some(&csrf)),
    )
    .await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        body_json(response).await,
        serde_json::json!({"error": "llm_not_configured"})
    );
}

#[tokio::test]
async fn operator_cannot_test_llm_and_no_usage_is_written() {
    let base_url = start_fake_llm().await;
    let llm = Some(LlmConfig {
        base_url,
        api_key: None,
        model: "fake-model".to_string(),
        max_tokens: 64,
        timeout: Duration::from_secs(5),
        plan_effort: None,
    });

    let state = state_with_llm_mcp(llm, Vec::new()).await;
    let (subject, cookie, csrf) = login(&state, &["operator"], chrono::Duration::hours(1)).await;

    let response = request(
        state.clone(),
        post_with_cookie("/api/connections/llm-test", &cookie, Some(&csrf)),
    )
    .await;

    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let mut conn = state.pool.acquire().await.expect("acquire connection");

    let usage_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM usage_record WHERE actor = $1")
        .bind(&subject)
        .fetch_one(&mut *conn)
        .await
        .expect("usage count");

    assert_eq!(usage_count, 0);
}

#[tokio::test]
async fn llm_test_writes_usage_and_audit_together() {
    let base_url = start_fake_llm().await;
    let llm = Some(LlmConfig {
        base_url,
        api_key: None,
        model: "fake-model".to_string(),
        max_tokens: 64,
        timeout: Duration::from_secs(5),
        plan_effort: None,
    });

    let state = state_with_llm_mcp(llm, Vec::new()).await;
    let (subject, cookie, csrf) = login(&state, &["admin"], chrono::Duration::hours(1)).await;

    let response = request(
        state.clone(),
        post_with_cookie("/api/connections/llm-test", &cookie, Some(&csrf)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let mut conn = state.pool.acquire().await.expect("acquire connection");
    let usage_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM usage_record WHERE actor = $1")
        .bind(&subject)
        .fetch_one(&mut *conn)
        .await
        .expect("usage count");
    let audit_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_event WHERE actor = $1 AND action = 'llm.test'",
    )
    .bind(&subject)
    .fetch_one(&mut *conn)
    .await
    .expect("audit count");

    assert_eq!((usage_count, audit_count), (1, 1));
}

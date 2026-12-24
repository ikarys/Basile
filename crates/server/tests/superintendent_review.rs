//! The platform review reads settings, every recent run and the Superintendent's usage, so it
//! lives in its own test binary: other tests touching those rows cannot run alongside it.
mod common;

use axum::http::StatusCode;
use basile_connectors::llm::LlmConfig;
use basile_domain::{Access, run::Budget};
use basile_server::superintendent::review_platform;
use basile_store::{cases, settings};
use common::*;
use serde_json::{Value, json};
use uuid::Uuid;

const KEY: &str = "run_max_tool_calls";

#[tokio::test]
async fn review_files_a_justified_setting_change_that_approval_applies() {
    let answer = json!({ "proposals": [
        { "key": KEY, "value": 60, "reason": "12 of 30 analyst runs ran out of tool calls." },
        { "key": KEY, "value": 1000, "reason": "Out of bounds, dropped." },
    ] });
    let (llm_url, llm) = start_scripted_llm(vec![json!({ "content": answer.to_string() })]).await;
    let state = state_with_llm_mcp(
        Some(LlmConfig {
            base_url: llm_url,
            api_key: None,
            model: "fake-model".into(),
            max_tokens: 1000,
            timeout: std::time::Duration::from_secs(20),
            plan_effort: None,
        }),
        vec![],
    )
    .await;
    let admin = Access {
        platform_admin: true,
        memberships: vec![],
    };
    let (subject, cookie, csrf) = login_with(&state, &admin, time::Duration::hours(1)).await;
    let mut conn = state.pool.acquire().await.expect("connection");
    let user: Uuid = sqlx::query_scalar("SELECT id FROM app_user WHERE subject = $1")
        .bind(&subject)
        .fetch_one(&mut *conn)
        .await
        .expect("user");
    for statement in [
        "DELETE FROM proposal WHERE kind = 'setting_change'",
        "DELETE FROM usage_record WHERE tool = 'superintendent'",
    ] {
        sqlx::query(statement)
            .execute(&mut *conn)
            .await
            .expect("clean slate");
    }
    settings::reset(&mut conn, KEY).await.expect("default");
    settings::reset(&mut conn, "superintendent_interval_hours")
        .await
        .expect("default");
    for _ in 0..10 {
        cases::create_discovery(
            &mut conn,
            "q",
            &[],
            user,
            json!([]),
            json!(Budget::DEFAULT),
            None,
        )
        .await
        .expect("run");
    }

    assert_eq!(
        review_platform(&state).await.expect("off"),
        0,
        "off by default"
    );
    assert!(llm.lock().expect("requests").is_empty());

    settings::set(&mut conn, "superintendent_interval_hours", 24, user)
        .await
        .expect("on");
    assert_eq!(review_platform(&state).await.expect("review"), 1);
    let brief = llm.lock().expect("requests")[0].to_string();
    assert!(
        brief.contains("budget_exhausted") && brief.contains(KEY),
        "{brief}"
    );
    assert_eq!(
        review_platform(&state).await.expect("second review"),
        0,
        "not due again within the interval"
    );

    let (id, payload): (Uuid, Value) =
        sqlx::query_as("SELECT id, payload FROM proposal WHERE kind = 'setting_change'")
            .fetch_one(&mut *conn)
            .await
            .expect("proposal");
    assert_eq!(payload["current"], 200);
    assert_eq!(payload["value"], 60);
    let response = request(
        state.clone(),
        put_json(
            &format!("/api/proposals/{id}"),
            &cookie,
            Some(&csrf),
            r#"{"decision":"approve"}"#,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        settings::load(&mut conn)
            .await
            .expect("load")
            .run_max_tool_calls,
        60
    );
    let audited: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_event WHERE action = 'platform.setting_updated' AND details->>'proposal' = $1",
    )
    .bind(id.to_string())
    .fetch_one(&mut *conn)
    .await
    .expect("audit");
    assert_eq!(audited, 1);

    settings::reset(&mut conn, KEY).await.expect("reset");
    settings::reset(&mut conn, "superintendent_interval_hours")
        .await
        .expect("reset");
}

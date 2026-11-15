//! The scheduler reads platform settings and every discovery case, so it lives in its own test
//! binary: other tests touching those rows cannot run alongside it.
mod common;

use std::collections::HashMap;

use basile_connectors::llm::LlmConfig;
use basile_server::map_api::scheduled_discovery;
use basile_store::{settings, users};
use common::*;
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn scheduled_discovery_runs_once_per_interval_for_the_admin_who_set_it() {
    let (url, _) = start_fake_mcp(json!([]), HashMap::new()).await;
    let (llm_url, _) = start_scripted_llm(vec![]).await;
    let servers = basile_connectors::mcp::from_yaml(
        &format!(
            "servers:\n  - id: s{}\n    name: Up\n    url: {url}\n",
            Uuid::new_v4().simple()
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
    let mut conn = state.pool.acquire().await.expect("connection");
    let admin = users::upsert_on_login(&mut conn, &format!("adm-{}", Uuid::new_v4()), None, "A")
        .await
        .expect("user")
        .id
        .0;
    sqlx::query(
        "UPDATE \"case\" SET created_at = now() - interval '1000 hours' WHERE kind = 'discovery'",
    )
    .execute(&mut *conn)
    .await
    .expect("backdate");

    settings::set(&mut conn, "discovery_interval_hours", 0, admin)
        .await
        .expect("off");
    assert_eq!(scheduled_discovery(&state).await.expect("off run"), None);

    settings::set(&mut conn, "discovery_interval_hours", 24, admin)
        .await
        .expect("on");
    let case = scheduled_discovery(&state)
        .await
        .expect("due run")
        .expect("a discovery is due");
    let (kind, by): (String, Uuid) =
        sqlx::query_as("SELECT kind, created_by FROM \"case\" WHERE id = $1")
            .bind(case)
            .fetch_one(&mut *conn)
            .await
            .expect("case");
    assert_eq!((kind.as_str(), by), ("discovery", admin));
    assert_eq!(
        scheduled_discovery(&state).await.expect("second run"),
        None,
        "one discovery per interval"
    );

    sqlx::query(
        "DELETE FROM job WHERE payload->>'run_id' IN (SELECT id::text FROM run WHERE case_id = $1)",
    )
    .bind(case)
    .execute(&mut *conn)
    .await
    .expect("drop the queued job");
    settings::set(&mut conn, "discovery_interval_hours", 0, admin)
        .await
        .expect("reset");
}

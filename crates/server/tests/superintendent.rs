mod common;
use common::*;

use axum::http::StatusCode;
use basile_domain::{Access, Membership, TeamRole};
use basile_server::AppState;
use basile_server::superintendent::review_casebook;
use basile_store::teams;
use serde_json::Value;
use uuid::Uuid;

const HOUR: chrono::Duration = chrono::Duration::hours(1);

/// A learned alias with the given counts on a fresh entity and source.
async fn seed_alias(state: &AppState, status: &str, hits: i64, misses_in_a_row: i64) -> i64 {
    let mut conn = state.pool.acquire().await.expect("connection");
    let suffix = Uuid::new_v4().simple();
    let stored = basile_store::map::store_alias(
        &mut conn,
        &format!("svc-{suffix}"),
        "service",
        &format!("src-{suffix}"),
        &format!("app={suffix}"),
        "learned",
        status,
        None,
    )
    .await
    .expect("alias");
    sqlx::query("UPDATE entity_alias SET hits = $2, misses_in_a_row = $3 WHERE id = $1")
        .bind(stored.alias_id)
        .bind(hits)
        .bind(misses_in_a_row)
        .execute(&mut *conn)
        .await
        .expect("counts");
    stored.alias_id
}

/// Superintendent proposals on `alias_id`: (id, status, payload).
async fn proposals_for(state: &AppState, alias_id: i64) -> Vec<(Uuid, String, Value)> {
    sqlx::query_as(
        "SELECT id, status, payload FROM proposal \
         WHERE kind = 'superintendent' AND team_id IS NULL AND payload->>'alias_id' = $1",
    )
    .bind(alias_id.to_string())
    .fetch_all(&state.pool)
    .await
    .expect("proposals")
}

async fn the_proposal(state: &AppState, alias_id: i64) -> (Uuid, String, Value) {
    let mut rows = proposals_for(state, alias_id).await;
    assert_eq!(rows.len(), 1);
    rows.remove(0)
}

async fn alias_status(state: &AppState, alias_id: i64) -> String {
    sqlx::query_scalar("SELECT status FROM entity_alias WHERE id = $1")
        .bind(alias_id)
        .fetch_one(&state.pool)
        .await
        .expect("alias status")
}

async fn decide(
    state: &AppState,
    access: &Access,
    id: Uuid,
    decision: &str,
) -> (String, StatusCode) {
    let (subject, cookie, csrf) = login_with(state, access, HOUR).await;
    let body = format!(r#"{{"decision":"{decision}"}}"#);
    let response = request(
        state.clone(),
        put_json(&format!("/api/proposals/{id}"), &cookie, Some(&csrf), &body),
    )
    .await;
    (subject, response.status())
}

fn platform_admin() -> Access {
    Access {
        platform_admin: true,
        memberships: vec![],
    }
}

#[tokio::test]
async fn well_used_alias_is_proposed_for_confirmation_once() {
    let state = state().await;
    let alias_id = seed_alias(&state, "proposed", 25, 0).await;

    review_casebook(&state.pool).await.expect("review");
    review_casebook(&state.pool).await.expect("review");

    let (_, status, payload) = the_proposal(&state, alias_id).await;
    assert_eq!(status, "pending");
    assert_eq!(payload["action"], "confirm");
    assert_eq!(payload["hits"], 25);
    assert_eq!(alias_status(&state, alias_id).await, "proposed");
}

#[tokio::test]
async fn failing_confirmed_alias_is_proposed_for_rejection() {
    let state = state().await;
    let alias_id = seed_alias(&state, "confirmed", 40, 3).await;

    review_casebook(&state.pool).await.expect("review");

    let (_, status, payload) = the_proposal(&state, alias_id).await;
    assert_eq!(status, "pending");
    assert_eq!(payload["action"], "reject");
}

#[tokio::test]
async fn quiet_alias_is_not_proposed() {
    let state = state().await;
    let alias_id = seed_alias(&state, "proposed", 5, 0).await;

    review_casebook(&state.pool).await.expect("review");

    assert!(proposals_for(&state, alias_id).await.is_empty());
}

#[tokio::test]
async fn team_admin_cannot_decide_a_platform_proposal() {
    let state = state().await;
    let alias_id = seed_alias(&state, "proposed", 25, 0).await;
    review_casebook(&state.pool).await.expect("review");
    let (id, _, _) = the_proposal(&state, alias_id).await;
    let mut conn = state.pool.acquire().await.expect("connection");
    let team = teams::create(&mut conn, &format!("t{}", Uuid::new_v4().simple()))
        .await
        .expect("team")
        .id
        .0;
    let team_admin = Access {
        platform_admin: false,
        memberships: vec![Membership {
            team_id: team,
            role: TeamRole::TeamAdmin,
        }],
    };

    let (_, status) = decide(&state, &team_admin, id, "approve").await;

    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(alias_status(&state, alias_id).await, "proposed");
}

#[tokio::test]
async fn approving_applies_the_alias_change_and_audits_it() {
    let state = state().await;
    let alias_id = seed_alias(&state, "proposed", 25, 0).await;
    review_casebook(&state.pool).await.expect("review");
    let (id, _, _) = the_proposal(&state, alias_id).await;

    let (subject, status) = decide(&state, &platform_admin(), id, "approve").await;

    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(alias_status(&state, alias_id).await, "confirmed");
    let audited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_event \
         WHERE actor = $1 AND action = 'map.alias_updated' AND target = $2",
    )
    .bind(&subject)
    .bind(alias_id.to_string())
    .fetch_one(&state.pool)
    .await
    .expect("audit count");
    assert_eq!(audited, 1);
}

#[tokio::test]
async fn rejecting_keeps_the_alias_and_is_not_proposed_again() {
    let state = state().await;
    let alias_id = seed_alias(&state, "proposed", 25, 0).await;
    review_casebook(&state.pool).await.expect("review");
    let (id, _, _) = the_proposal(&state, alias_id).await;

    let (_, status) = decide(&state, &platform_admin(), id, "reject").await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    review_casebook(&state.pool).await.expect("review");

    assert_eq!(alias_status(&state, alias_id).await, "proposed");
    let (_, status, _) = the_proposal(&state, alias_id).await;
    assert_eq!(status, "rejected");
}

#[tokio::test]
async fn stale_proposal_for_a_deleted_alias_is_refused() {
    let state = state().await;
    let alias_id = seed_alias(&state, "proposed", 25, 0).await;
    review_casebook(&state.pool).await.expect("review");
    let (id, _, _) = the_proposal(&state, alias_id).await;
    sqlx::query("DELETE FROM entity_alias WHERE id = $1")
        .bind(alias_id)
        .execute(&state.pool)
        .await
        .expect("delete alias");

    let (_, status) = decide(&state, &platform_admin(), id, "approve").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, status, _) = the_proposal(&state, alias_id).await;
    assert_eq!(status, "pending");
}

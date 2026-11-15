mod common;
use common::*;

use axum::http::StatusCode;
use basile_domain::proposal::{LabelSuggestion, ProposalKind};
use basile_domain::{Access, Membership, TeamRole};
use basile_server::AppState;
use basile_store::proposals::{self, NewProposal};
use basile_store::teams;
use uuid::Uuid;

const HOUR: chrono::Duration = chrono::Duration::hours(1);

struct Session {
    subject: String,
    cookie: String,
    csrf: String,
}

async fn team(state: &AppState) -> Uuid {
    let mut conn = state.pool.acquire().await.expect("connection");
    teams::create(&mut conn, &format!("t{}", Uuid::new_v4().simple()))
        .await
        .expect("team")
        .id
        .0
}

async fn member(state: &AppState, team: Uuid, role: TeamRole) -> Session {
    let access = Access {
        platform_admin: false,
        memberships: vec![Membership {
            team_id: team,
            role,
        }],
    };
    let (subject, cookie, csrf) = login_with(state, &access, HOUR).await;
    Session {
        subject,
        cookie,
        csrf,
    }
}

async fn platform_admin(state: &AppState) -> Session {
    let access = Access {
        platform_admin: true,
        memberships: vec![],
    };
    let (subject, cookie, csrf) = login_with(state, &access, HOUR).await;
    Session {
        subject,
        cookie,
        csrf,
    }
}

async fn audit_count(state: &AppState, actor: &str, action: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit_event WHERE actor = $1 AND action = $2")
        .bind(actor)
        .bind(action)
        .fetch_one(&state.pool)
        .await
        .expect("audit count")
}

async fn propose(state: &AppState, team: Option<Uuid>, value: &str) -> Option<Uuid> {
    let suggestion = LabelSuggestion {
        source: "prom".into(),
        target: "deploy/immich".into(),
        key: "app".into(),
        value: value.to_string(),
        reason: "logs use this name".into(),
    };
    let fingerprint = suggestion.fingerprint();
    let payload = serde_json::to_value(&suggestion).expect("payload");
    let mut conn = state.pool.acquire().await.expect("connection");

    proposals::propose(
        &mut conn,
        NewProposal {
            kind: ProposalKind::LabelSuggestion,
            team_id: team,
            case_id: None,
            run_id: None,
            fingerprint: &fingerprint,
            payload,
            justification: &[],
        },
    )
    .await
    .expect("propose")
}

/// Whether `who` sees proposal `id` in the list filtered by `status`.
async fn lists(state: &AppState, who: &Session, status: &str, id: Uuid) -> bool {
    let response = request(
        state.clone(),
        get_with_cookie(&format!("/api/proposals?status={status}"), &who.cookie),
    )
    .await;
    body_json(response)
        .await
        .as_array()
        .expect("array")
        .iter()
        .any(|proposal| proposal["id"] == id.to_string())
}

#[tokio::test]
async fn pending_proposal_is_listed_to_its_team_only() {
    let state = state().await;
    let team_a = team(&state).await;
    let team_b = team(&state).await;
    let viewer_a = member(&state, team_a, TeamRole::Viewer).await;
    let viewer_b = member(&state, team_b, TeamRole::Viewer).await;
    let value = format!("immich-{}", Uuid::new_v4().simple());
    let id = propose(&state, Some(team_a), &value)
        .await
        .expect("proposal");

    assert!(lists(&state, &viewer_a, "pending", id).await);

    assert!(!lists(&state, &viewer_b, "pending", id).await);

    let mut conn = state.pool.acquire().await.expect("connection");
    let proposal = proposals::get(&mut conn, id)
        .await
        .expect("get")
        .expect("found");
    assert_eq!(proposal.status, "pending");
}

#[tokio::test]
async fn only_a_team_admin_decides_a_team_proposal() {
    let state = state().await;
    let own = team(&state).await;
    let other = team(&state).await;
    let operator = member(&state, own, TeamRole::Operator).await;
    let other_admin = member(&state, other, TeamRole::TeamAdmin).await;
    let admin = member(&state, own, TeamRole::TeamAdmin).await;
    let value = format!("immich-{}", Uuid::new_v4().simple());
    let id = propose(&state, Some(own), &value).await.expect("proposal");
    let path = format!("/api/proposals/{id}");
    let body = r#"{"decision":"approve"}"#;

    let response = request(
        state.clone(),
        put_json(&path, &operator.cookie, Some(&operator.csrf), body),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = request(
        state.clone(),
        put_json(&path, &other_admin.cookie, Some(&other_admin.csrf), body),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = request(
        state.clone(),
        put_json(&path, &admin.cookie, Some(&admin.csrf), body),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let response = request(
        state.clone(),
        get_with_cookie("/api/proposals?status=approved", &admin.cookie),
    )
    .await;
    let listed = body_json(response).await;
    let proposal = listed
        .as_array()
        .expect("array")
        .iter()
        .find(|proposal| proposal["id"] == id.to_string())
        .expect("approved proposal");
    assert_eq!(proposal["status"].as_str(), Some("approved"));
    assert_eq!(
        proposal["decided_by"].as_str(),
        Some(admin.subject.as_str())
    );

    assert_eq!(
        audit_count(&state, &admin.subject, "proposal.decided").await,
        1
    );

    let response = request(
        state.clone(),
        put_json(&path, &admin.cookie, Some(&admin.csrf), body),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn rejection_blocks_the_same_proposal() {
    let state = state().await;
    let team = team(&state).await;
    let admin = member(&state, team, TeamRole::TeamAdmin).await;
    let unique = Uuid::new_v4().simple().to_string();
    let value = format!("immich-{unique}");
    let id = propose(&state, Some(team), &value).await.expect("proposal");
    let path = format!("/api/proposals/{id}");

    let response = request(
        state.clone(),
        put_json(
            &path,
            &admin.cookie,
            Some(&admin.csrf),
            r#"{"decision":"reject"}"#,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let second_value = format!("  IMMICH-{unique}  ");
    assert_eq!(propose(&state, Some(team), &second_value).await, None);
}

#[tokio::test]
async fn platform_proposal_needs_a_platform_admin() {
    let state = state().await;
    let team = team(&state).await;
    let team_admin = member(&state, team, TeamRole::TeamAdmin).await;
    let platform = platform_admin(&state).await;
    let value = format!("immich-{}", Uuid::new_v4().simple());
    let id = propose(&state, None, &value).await.expect("proposal");
    let path = format!("/api/proposals/{id}");

    let response = request(
        state.clone(),
        put_json(
            &path,
            &team_admin.cookie,
            Some(&team_admin.csrf),
            r#"{"decision":"approve"}"#,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    assert!(!lists(&state, &team_admin, "pending", id).await);

    assert!(lists(&state, &platform, "pending", id).await);

    let response = request(
        state.clone(),
        put_json(
            &path,
            &platform.cookie,
            Some(&platform.csrf),
            r#"{"decision":"approve"}"#,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn decision_input_is_checked() {
    let state = state().await;
    let team = team(&state).await;
    let admin = member(&state, team, TeamRole::TeamAdmin).await;
    let value = format!("immich-{}", Uuid::new_v4().simple());
    let id = propose(&state, Some(team), &value).await.expect("proposal");
    let path = format!("/api/proposals/{id}");

    let response = request(
        state.clone(),
        put_json(
            &path,
            &admin.cookie,
            Some(&admin.csrf),
            r#"{"decision":"maybe"}"#,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let unknown = Uuid::new_v4();
    let response = request(
        state.clone(),
        put_json(
            &format!("/api/proposals/{unknown}"),
            &admin.cookie,
            Some(&admin.csrf),
            r#"{"decision":"approve"}"#,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let response = request(
        state.clone(),
        get_with_cookie("/api/proposals?status=bogus", &admin.cookie),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let response = request(
        state.clone(),
        put_json(&path, &admin.cookie, None, r#"{"decision":"approve"}"#),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

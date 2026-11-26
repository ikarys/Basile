mod common;

use axum::http::StatusCode;
use basile_domain::{Access, Membership, TeamRole};
use basile_store::{audit, sessions, teams, users};
use common::*;

#[tokio::test]
async fn healthz_returns_ok() {
    let state = state().await;
    let response = request(state, get("/healthz")).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_text(response).await, "ok");
}

#[tokio::test]
async fn readyz_returns_ok() {
    let state = state().await;
    let response = request(state, get("/readyz")).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_text(response).await, "ok");
}

#[tokio::test]
async fn unknown_route_returns_404() {
    let state = state().await;
    let response = request(state, get("/nope")).await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn api_me_without_cookie_returns_401() {
    let state = state().await;
    let response = request(state, get("/api/me")).await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn api_me_with_viewer_session_returns_memberships() {
    let state = state().await;
    let mut conn = state.pool.acquire().await.expect("acquire connection");
    let team = teams::create(&mut conn, &format!("team-{}", uuid::Uuid::new_v4()))
        .await
        .expect("create team");
    let access = Access {
        platform_admin: false,
        memberships: vec![Membership {
            team_id: team.id.0,
            role: TeamRole::Viewer,
        }],
    };
    let (_, cookie, _csrf) = login_with(&state, &access, chrono::Duration::hours(1)).await;

    let response = request(state, get_with_cookie("/api/me", &cookie)).await;

    assert_eq!(response.status(), StatusCode::OK);
    let value = body_json(response).await;
    assert_eq!(value["platform_admin"], false);
    assert_eq!(
        value["memberships"],
        serde_json::json!([{
            "team_id": team.id.0,
            "team_name": team.name.to_string(),
            "role": "viewer"
        }])
    );
}

#[tokio::test]
async fn api_me_with_expired_session_returns_401() {
    let state = state().await;
    let (_, cookie, _csrf) = login(&state, &["viewer"], chrono::Duration::minutes(-1)).await;

    let response = request(state, get_with_cookie("/api/me", &cookie)).await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn api_me_with_empty_roles_returns_403() {
    let state = state().await;
    let (_, cookie, _csrf) = login(&state, &[], chrono::Duration::hours(1)).await;

    let response = request(state, get_with_cookie("/api/me", &cookie)).await;

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn logout_requires_csrf_and_records_audit() {
    let state = state().await;
    let (_, cookie, csrf) = login(&state, &["admin"], chrono::Duration::hours(1)).await;
    let token = cookie.strip_prefix("as_session=").expect("session cookie");

    let mut conn = state.pool.acquire().await.expect("acquire connection");
    let session = sessions::find_valid(&mut conn, token)
        .await
        .expect("find session")
        .expect("session exists");
    let user = users::get(&mut conn, session.user_id.0)
        .await
        .expect("get user")
        .expect("user exists");
    let subject = user.subject.to_string();

    let response = request(
        state.clone(),
        post_with_cookie("/auth/logout", &cookie, None),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = request(
        state.clone(),
        post_with_cookie("/auth/logout", &cookie, Some("wrong")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = request(
        state.clone(),
        post_with_cookie("/auth/logout", &cookie, Some(&csrf)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let response = request(state.clone(), get_with_cookie("/api/me", &cookie)).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let events = audit::list(
        &mut conn,
        &audit::AuditFilter {
            actor: Some(&subject),
            action: None,
            before_id: None,
            limit: 10,
        },
    )
    .await
    .expect("list audit events");

    assert!(
        events
            .iter()
            .any(|event| event.action.to_string() == "auth.logout")
    );
}

#[tokio::test]
async fn login_without_oidc_returns_404() {
    let state = state().await;
    let response = request(state, get("/auth/login")).await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn every_api_route_requires_a_session() {
    let state = state().await;
    // Every new /api route is added here.
    let routes = [
        ("/api/me", get("/api/me")),
        ("/api/tools", get("/api/tools")),
        ("/api/audit", get("/api/audit")),
        ("/api/connections", get("/api/connections")),
        ("/api/usage", get("/api/usage")),
        ("/api/teams", get("/api/teams")),
        ("/api/recipes", get("/api/recipes")),
        ("/api/cases", get("/api/cases")),
        ("/api/cases/x", get("/api/cases/x")),
        ("/api/cases/x/events", get("/api/cases/x/events")),
        ("/api/evidence/1", get("/api/evidence/1")),
        (
            "/api/cases (POST)",
            axum::http::Request::builder()
                .method("POST")
                .uri("/api/cases")
                .header("content-type", "application/json")
                .body(axum::body::Body::from("{}"))
                .expect("build request"),
        ),
        (
            "/api/cases/x/cancel",
            axum::http::Request::builder()
                .method("POST")
                .uri("/api/cases/x/cancel")
                .body(axum::body::Body::empty())
                .expect("build request"),
        ),
        ("/api/accounts", get("/api/accounts")),
        ("/api/teams/x/groups", get("/api/teams/x/groups")),
        ("/api/teams/x/members", get("/api/teams/x/members")),
        (
            "/api/teams/x/alert-webhook",
            get("/api/teams/x/alert-webhook"),
        ),
        ("/api/catalogue", get("/api/catalogue")),
        (
            "/api/analytics/alert-correlation (POST)",
            axum::http::Request::builder()
                .method("POST")
                .uri("/api/analytics/alert-correlation")
                .body(axum::body::Body::empty())
                .expect("build request"),
        ),
        (
            "/api/alerts (POST)",
            axum::http::Request::builder()
                .method("POST")
                .uri("/api/alerts")
                .header("content-type", "application/json")
                .body(axum::body::Body::from("{}"))
                .expect("build request"),
        ),
        (
            "/api/teams (POST)",
            axum::http::Request::builder()
                .method("POST")
                .uri("/api/teams")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(r#"{"name":"t"}"#))
                .expect("build request"),
        ),
        (
            "/api/teams/x (DELETE)",
            axum::http::Request::builder()
                .method("DELETE")
                .uri("/api/teams/x")
                .body(axum::body::Body::empty())
                .expect("build request"),
        ),
        (
            "/api/accounts (POST)",
            axum::http::Request::builder()
                .method("POST")
                .uri("/api/accounts")
                .header("content-type", "application/json")
                .body(axum::body::Body::from("{}"))
                .expect("build request"),
        ),
        (
            "/api/accounts/x/reset-link",
            axum::http::Request::builder()
                .method("POST")
                .uri("/api/accounts/x/reset-link")
                .body(axum::body::Body::empty())
                .expect("build request"),
        ),
        (
            "/api/connections/llm-test",
            axum::http::Request::builder()
                .method("POST")
                .uri("/api/connections/llm-test")
                .body(axum::body::Body::empty())
                .expect("build request"),
        ),
        ("/api/platform/settings", get("/api/platform/settings")),
        (
            "/api/platform/settings/x (PUT)",
            axum::http::Request::builder()
                .method("PUT")
                .uri("/api/platform/settings/x")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(r#"{"value":null}"#))
                .expect("build request"),
        ),
        (
            "/api/me/locale",
            axum::http::Request::builder()
                .method("PUT")
                .uri("/api/me/locale")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(r#"{"locale":"fr"}"#))
                .expect("build request"),
        ),
    ];

    for (path, req) in routes {
        let response = request(state.clone(), req).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(
            body_json(response).await,
            serde_json::json!({"error": "unauthenticated"}),
            "{path}"
        );
    }
}

#[tokio::test]
async fn forbidden_body_is_a_code() {
    let state = state().await;
    let (_, cookie, _csrf) = login(&state, &["viewer"], chrono::Duration::hours(1)).await;

    let response = request(state, get_with_cookie("/api/audit", &cookie)).await;

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        body_json(response).await,
        serde_json::json!({"error": "forbidden"})
    );
}

#[tokio::test]
async fn locale_round_trip() {
    let state = state().await;
    let (_, cookie, csrf) = login(&state, &["viewer"], chrono::Duration::hours(1)).await;
    let path = "/api/me/locale";

    let response = request(
        state.clone(),
        put_json(path, &cookie, Some(&csrf), r#"{"locale":"fr"}"#),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let response = request(state.clone(), get_with_cookie("/api/me", &cookie)).await;
    assert_eq!(body_json(response).await["locale"], "fr");

    let response = request(
        state.clone(),
        put_json(path, &cookie, Some(&csrf), r#"{"locale":"xx"}"#),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        body_json(response).await,
        serde_json::json!({"error": "invalid_locale"})
    );

    let response = request(
        state.clone(),
        put_json(path, &cookie, Some(&csrf), r#"{"locale":null}"#),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let response = request(state.clone(), get_with_cookie("/api/me", &cookie)).await;
    assert_eq!(body_json(response).await["locale"], serde_json::Value::Null);

    let response = request(state, put_json(path, &cookie, None, r#"{"locale":"fr"}"#)).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

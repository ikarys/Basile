mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use basile_domain::Access;
use common::*;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

const HOUR: chrono::Duration = chrono::Duration::hours(1);

fn admin() -> Access {
    Access {
        platform_admin: true,
        memberships: vec![],
    }
}

fn call(method: &str, path: &str, cookie: &str, csrf: &str, body: Option<&str>) -> Request<Body> {
    let builder = Request::builder()
        .method(Method::from_bytes(method.as_bytes()).unwrap())
        .uri(path)
        .header("cookie", cookie)
        .header("x-csrf-token", csrf);

    match body {
        Some(body) => builder
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    }
}

async fn active_ids(pool: &PgPool) -> Vec<String> {
    let mut conn = pool.acquire().await.expect("pool connection");
    let recipes = basile_store::recipes::list(&mut conn)
        .await
        .expect("recipes list");
    basile_precinct::recipe::active(&recipes)
        .into_iter()
        .map(|recipe| recipe.id)
        .collect()
}

async fn audit_count(pool: &PgPool, actor: &str, action: &str, target: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM audit_event \
         WHERE actor = $1 AND action = $2 AND target = $3",
    )
    .bind(actor)
    .bind(action)
    .bind(target)
    .fetch_one(pool)
    .await
    .expect("audit count")
}

#[tokio::test]
async fn non_admin_is_forbidden() {
    let app_state = state().await;
    let access = Access {
        platform_admin: false,
        memberships: vec![],
    };
    let (_subject, cookie, csrf) = login_with(&app_state, &access, HOUR).await;

    let response = request(app_state.clone(), get_with_cookie("/api/recipes", &cookie)).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(body_json(response).await, json!({ "error": "forbidden" }));

    let body = json!({ "yaml": "id: forbidden", "enabled": true }).to_string();
    let response = request(
        app_state.clone(),
        call("POST", "/api/recipes", &cookie, &csrf, Some(&body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(body_json(response).await, json!({ "error": "forbidden" }));
}

#[tokio::test]
async fn invalid_recipe_is_refused_with_its_reason() {
    let app_state = state().await;
    let (_subject, cookie, csrf) = login_with(&app_state, &admin(), HOUR).await;

    let body = json!({ "yaml": "id: broken", "enabled": true }).to_string();
    let response = request(
        app_state.clone(),
        call("POST", "/api/recipes", &cookie, &csrf, Some(&body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = body_json(response).await;
    assert_eq!(body.get("error"), Some(&json!("invalid_recipe")));
    let reason = body.get("reason").and_then(Value::as_str).expect("reason");
    assert!(!reason.is_empty());

    let list =
        body_json(request(app_state.clone(), get_with_cookie("/api/recipes", &cookie)).await).await;
    assert!(
        list.as_array()
            .unwrap()
            .iter()
            .all(|recipe| recipe.get("id") != Some(&json!("broken")))
    );
}

#[tokio::test]
async fn custom_recipe_lifecycle_is_audited() {
    let app_state = state().await;
    let pool = app_state.pool.clone();
    let (subject, cookie, csrf) = login_with(&app_state, &admin(), HOUR).await;

    let id = format!("t{}", Uuid::new_v4().simple());
    let yaml = basile_precinct::recipe::builtin_yaml("victoriametrics")
        .unwrap()
        .replace("id: victoriametrics", &format!("id: {id}"));
    let create_body = json!({ "yaml": yaml, "enabled": true }).to_string();

    let response = request(
        app_state.clone(),
        call("POST", "/api/recipes", &cookie, &csrf, Some(&create_body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);

    let list =
        body_json(request(app_state.clone(), get_with_cookie("/api/recipes", &cookie)).await).await;
    let entry = list
        .as_array()
        .unwrap()
        .iter()
        .find(|recipe| recipe.get("id") == Some(&json!(id)))
        .expect("created recipe in list");
    assert_eq!(entry.get("builtin"), Some(&json!(false)));
    assert_eq!(entry.get("kind"), Some(&json!("metrics")));

    let ids = active_ids(&pool).await;
    assert!(ids.contains(&id));

    let put_body = json!({ "yaml": yaml, "enabled": false }).to_string();
    let response = request(
        app_state.clone(),
        put_json(
            &format!("/api/recipes/{id}"),
            &cookie,
            Some(&csrf),
            &put_body,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let ids = active_ids(&pool).await;
    assert!(!ids.contains(&id));

    let response = request(
        app_state.clone(),
        call(
            "DELETE",
            &format!("/api/recipes/{id}"),
            &cookie,
            &csrf,
            None,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let response = request(
        app_state.clone(),
        call(
            "DELETE",
            &format!("/api/recipes/{id}"),
            &cookie,
            &csrf,
            None,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    assert_eq!(audit_count(&pool, &subject, "recipe.created", &id).await, 1);
    assert_eq!(audit_count(&pool, &subject, "recipe.updated", &id).await, 1);
    assert_eq!(audit_count(&pool, &subject, "recipe.deleted", &id).await, 1);
}

#[tokio::test]
async fn builtin_cannot_be_deleted_or_duplicated() {
    let app_state = state().await;
    let (_subject, cookie, csrf) = login_with(&app_state, &admin(), HOUR).await;

    let response = request(
        app_state.clone(),
        call("DELETE", "/api/recipes/victorialogs", &cookie, &csrf, None),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(body_json(response).await, json!({ "error": "builtin" }));

    let yaml = basile_precinct::recipe::builtin_yaml("victoriametrics").unwrap();
    let body = json!({ "yaml": yaml, "enabled": true }).to_string();
    let response = request(
        app_state.clone(),
        call("POST", "/api/recipes", &cookie, &csrf, Some(&body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        body_json(response).await,
        json!({ "error": "already_exists" })
    );
}

#[tokio::test]
async fn builtin_can_be_disabled_and_reset() {
    let app_state = state().await;
    let pool = app_state.pool.clone();
    let (_subject, cookie, csrf) = login_with(&app_state, &admin(), HOUR).await;

    let disable_body = json!({ "yaml": null, "enabled": false }).to_string();
    let disable_response = request(
        app_state.clone(),
        put_json(
            "/api/recipes/victorialogs",
            &cookie,
            Some(&csrf),
            &disable_body,
        ),
    )
    .await;
    let disabled_ids = active_ids(&pool).await;
    let list_response = request(app_state.clone(), get_with_cookie("/api/recipes", &cookie)).await;

    let enable_body = json!({ "yaml": null, "enabled": true }).to_string();
    let enable_response = request(
        app_state.clone(),
        put_json(
            "/api/recipes/victorialogs",
            &cookie,
            Some(&csrf),
            &enable_body,
        ),
    )
    .await;
    let enabled_ids = active_ids(&pool).await;

    assert_eq!(disable_response.status(), StatusCode::NO_CONTENT);
    assert!(!disabled_ids.iter().any(|id| id.as_str() == "victorialogs"));
    let list = body_json(list_response).await;
    let entry = list
        .as_array()
        .unwrap()
        .iter()
        .find(|recipe| recipe.get("id") == Some(&json!("victorialogs")))
        .expect("builtin in list");
    assert_eq!(entry.get("enabled"), Some(&json!(false)));
    assert_eq!(enable_response.status(), StatusCode::NO_CONTENT);
    assert!(enabled_ids.iter().any(|id| id.as_str() == "victorialogs"));
}

#[tokio::test]
async fn edit_cannot_change_the_id() {
    let app_state = state().await;
    let (_subject, cookie, csrf) = login_with(&app_state, &admin(), HOUR).await;

    let id = format!("t{}", Uuid::new_v4().simple());
    let yaml = basile_precinct::recipe::builtin_yaml("victoriametrics")
        .unwrap()
        .replace("id: victoriametrics", &format!("id: {id}"));
    let create_body = json!({ "yaml": yaml, "enabled": true }).to_string();

    let response = request(
        app_state.clone(),
        call("POST", "/api/recipes", &cookie, &csrf, Some(&create_body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);

    let other_id = format!("t{}", Uuid::new_v4().simple());
    let other_yaml = basile_precinct::recipe::builtin_yaml("victoriametrics")
        .unwrap()
        .replace("id: victoriametrics", &format!("id: {other_id}"));
    let put_body = json!({ "yaml": other_yaml, "enabled": true }).to_string();

    let response = request(
        app_state.clone(),
        put_json(
            &format!("/api/recipes/{id}"),
            &cookie,
            Some(&csrf),
            &put_body,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        body_json(response).await.get("error"),
        Some(&json!("invalid_recipe"))
    );

    let _ = request(
        app_state.clone(),
        call(
            "DELETE",
            &format!("/api/recipes/{id}"),
            &cookie,
            &csrf,
            None,
        ),
    )
    .await;
}

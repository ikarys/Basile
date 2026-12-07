use basile_store::{PgPool, connect, mcp_servers};
use serde_json::json;
use uuid::Uuid;

async fn pool() -> PgPool {
    let url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must point to a migrated database (just test)");
    connect(&url).await.unwrap()
}

fn id() -> String {
    format!("t-{}", &Uuid::new_v4().simple().to_string()[..12])
}

#[tokio::test]
async fn insert_get_list_round_trip() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let id = id();
    let tools = vec!["a".to_string(), "b".to_string()];
    let fan_out = json!({"argument": "tenant", "values": ["0:0", "0:1"]});
    let server = mcp_servers::NewServer {
        id: &id,
        name: "Grafana",
        url: "https://grafana.example",
        enabled: true,
        allowed_tools: Some(&tools),
        fan_out: Some(&fan_out),
        headers: Some(vec![1, 2, 3]),
        oauth: false,
    };

    assert!(
        mcp_servers::insert(&mut conn, &server, Uuid::new_v4())
            .await
            .unwrap()
    );

    let got = mcp_servers::get(&mut conn, &id)
        .await
        .unwrap()
        .expect("server to exist");
    assert_eq!(got.id.as_str(), id);
    assert_eq!(got.name.as_str(), "Grafana");
    assert_eq!(got.url.as_str(), "https://grafana.example");
    assert!(got.enabled.0);
    assert_eq!(
        got.allowed_tools.as_ref().map(|j| j.0.clone()),
        Some(json!(["a", "b"]))
    );
    assert_eq!(got.fan_out.as_ref().map(|j| j.0.clone()), Some(fan_out));
    assert_eq!(
        got.headers.as_ref().map(|b| b.0.clone()),
        Some(vec![1, 2, 3])
    );

    let list = mcp_servers::list(&mut conn).await.unwrap();
    assert!(list.iter().any(|s| s.id.as_str() == id));
}

#[tokio::test]
async fn insert_refuses_a_taken_id() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let id = id();
    let server = mcp_servers::NewServer {
        id: &id,
        name: "Grafana",
        url: "https://grafana.example",
        enabled: true,
        allowed_tools: None,
        fan_out: None,
        headers: None,
        oauth: false,
    };

    assert!(
        mcp_servers::insert(&mut conn, &server, Uuid::new_v4())
            .await
            .unwrap()
    );
    assert!(
        !mcp_servers::insert(&mut conn, &server, Uuid::new_v4())
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn update_keeps_removes_or_sets_the_key() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let id = id();
    let server = mcp_servers::NewServer {
        id: &id,
        name: "Grafana",
        url: "https://grafana.example",
        enabled: true,
        allowed_tools: None,
        fan_out: None,
        headers: Some(vec![1, 2, 3]),
        oauth: false,
    };
    assert!(
        mcp_servers::insert(&mut conn, &server, Uuid::new_v4())
            .await
            .unwrap()
    );

    let keep = mcp_servers::ServerUpdate {
        name: "Renamed",
        url: "https://grafana.example",
        enabled: true,
        allowed_tools: None,
        fan_out: None,
        headers: mcp_servers::HeadersChange::Keep,
        oauth: false,
    };
    assert!(mcp_servers::update(&mut conn, &id, &keep).await.unwrap());
    let got = mcp_servers::get(&mut conn, &id).await.unwrap().unwrap();
    assert_eq!(got.name.as_str(), "Renamed");
    assert_eq!(
        got.headers.as_ref().map(|b| b.0.clone()),
        Some(vec![1, 2, 3])
    );

    let set = mcp_servers::ServerUpdate {
        name: "Renamed",
        url: "https://grafana.example",
        enabled: true,
        allowed_tools: None,
        fan_out: None,
        headers: mcp_servers::HeadersChange::Set(vec![9]),
        oauth: false,
    };
    assert!(mcp_servers::update(&mut conn, &id, &set).await.unwrap());
    let got = mcp_servers::get(&mut conn, &id).await.unwrap().unwrap();
    assert_eq!(got.headers.as_ref().map(|b| b.0.clone()), Some(vec![9]));

    let remove = mcp_servers::ServerUpdate {
        name: "Renamed",
        url: "https://grafana.example",
        enabled: true,
        allowed_tools: None,
        fan_out: None,
        headers: mcp_servers::HeadersChange::Remove,
        oauth: false,
    };
    assert!(mcp_servers::update(&mut conn, &id, &remove).await.unwrap());
    let got = mcp_servers::get(&mut conn, &id).await.unwrap().unwrap();
    assert_eq!(got.headers.as_ref().map(|b| b.0.clone()), None);

    let unknown = mcp_servers::ServerUpdate {
        name: "Renamed",
        url: "https://grafana.example",
        enabled: true,
        allowed_tools: None,
        fan_out: None,
        headers: mcp_servers::HeadersChange::Keep,
        oauth: false,
    };
    assert!(
        !mcp_servers::update(&mut conn, "t-unknown", &unknown)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn delete_removes_policies_and_tools() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let id = id();
    let server = mcp_servers::NewServer {
        id: &id,
        name: "Grafana",
        url: "https://grafana.example",
        enabled: true,
        allowed_tools: None,
        fan_out: None,
        headers: None,
        oauth: false,
    };
    assert!(
        mcp_servers::insert(&mut conn, &server, Uuid::new_v4())
            .await
            .unwrap()
    );

    sqlx::query(
        "INSERT INTO tool_policy (id, team_id, source_id, read, write, destructive, overrides) \
         VALUES ($1, NULL, $2, true, false, false, '{}')",
    )
    .bind(Uuid::new_v4())
    .bind(&id)
    .execute(&mut *conn)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO mcp_tool (source_id, name, hint_category, first_seen) \
         VALUES ($1, 'x', 'read', now())",
    )
    .bind(&id)
    .execute(&mut *conn)
    .await
    .unwrap();

    assert!(mcp_servers::delete(&mut conn, &id).await.unwrap());

    let policies =
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tool_policy WHERE source_id = $1")
            .bind(&id)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    let tools = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM mcp_tool WHERE source_id = $1")
        .bind(&id)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert_eq!(policies, 0);
    assert_eq!(tools, 0);
    assert!(mcp_servers::get(&mut conn, &id).await.unwrap().is_none());
    assert!(!mcp_servers::delete(&mut conn, &id).await.unwrap());
}

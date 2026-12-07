use basile_store::mcp_oauth::{self, OAuthClient};
use basile_store::secret_box::SecretBox;
use basile_store::{PgConnection, PgPool, connect, mcp_servers, users};
use uuid::Uuid;

async fn pool() -> PgPool {
    let url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must point to a migrated database (just test)");
    connect(&url).await.unwrap()
}

fn secrets() -> SecretBox {
    SecretBox::from_base64("BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=").unwrap()
}

async fn new_source(conn: &mut PgConnection, url: &str) -> String {
    let id = format!("o-{}", &Uuid::new_v4().simple().to_string()[..12]);
    let server = mcp_servers::NewServer {
        id: &id,
        name: "Grafana",
        url,
        enabled: true,
        allowed_tools: None,
        fan_out: None,
        headers: None,
        oauth: true,
    };
    assert!(
        mcp_servers::insert(conn, &server, Uuid::new_v4())
            .await
            .unwrap()
    );
    id
}

async fn user(conn: &mut PgConnection) -> Uuid {
    let subject = format!("oauth-{}", Uuid::new_v4());
    users::upsert_on_login(conn, &subject, None, "O")
        .await
        .unwrap()
        .id
        .0
}

async fn sealed_token(conn: &mut PgConnection, source: &str, user: Option<Uuid>) -> Vec<u8> {
    sqlx::query_scalar(
        "SELECT credentials FROM mcp_oauth_token \
         WHERE source_id = $1 AND user_id IS NOT DISTINCT FROM $2",
    )
    .bind(source)
    .bind(user)
    .fetch_one(&mut *conn)
    .await
    .unwrap()
}

async fn copy_token(conn: &mut PgConnection, bytes: &[u8], source: &str, user: Option<Uuid>) {
    sqlx::query(
        "INSERT INTO mcp_oauth_token \
         (id, source_id, user_id, credentials, connected_at, needs_reconnect) \
         VALUES ($1, $2, $3, $4, now(), false)",
    )
    .bind(Uuid::new_v4())
    .bind(source)
    .bind(user)
    .bind(bytes)
    .execute(&mut *conn)
    .await
    .unwrap();
}

async fn token_count(conn: &mut PgConnection, source: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM mcp_oauth_token WHERE source_id = $1")
        .bind(source)
        .fetch_one(&mut *conn)
        .await
        .unwrap()
}

fn client() -> OAuthClient {
    OAuthClient {
        client_id: "client-1".to_string(),
        client_secret: Some("client-secret-do-not-leak".to_string()),
        scopes: vec!["read".to_string()],
    }
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

#[tokio::test]
async fn token_theft_credentials_are_sealed_and_do_not_open_on_another_row() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let secrets = secrets();
    let source = new_source(&mut conn, "https://grafana.example/mcp").await;
    let other_source = new_source(&mut conn, "https://grafana.example/mcp").await;
    let owner = user(&mut conn).await;
    let thief = user(&mut conn).await;
    let credentials = r#"{"access_token":"at-plaintext-marker"}"#;

    mcp_oauth::save_token(&mut conn, &secrets, &source, None, credentials, Some(owner))
        .await
        .unwrap();
    mcp_oauth::save_token(&mut conn, &secrets, &source, Some(owner), credentials, None)
        .await
        .unwrap();

    let shared = sealed_token(&mut conn, &source, None).await;
    let own = sealed_token(&mut conn, &source, Some(owner)).await;
    assert!(!contains(&shared, "at-plaintext-marker"));
    assert!(!contains(&own, "at-plaintext-marker"));
    assert_eq!(
        mcp_oauth::token(&mut conn, &secrets, &source, None)
            .await
            .unwrap()
            .as_deref(),
        Some(credentials)
    );

    // Each copy lands on a row whose label differs from the one the bytes were sealed for.
    copy_token(&mut conn, &shared, &other_source, None).await;
    copy_token(&mut conn, &own, &source, Some(thief)).await;
    copy_token(&mut conn, &shared, &other_source, Some(owner)).await;
    assert_eq!(
        mcp_oauth::token(&mut conn, &secrets, &other_source, None)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        mcp_oauth::token(&mut conn, &secrets, &source, Some(thief))
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        mcp_oauth::token(&mut conn, &secrets, &other_source, Some(owner))
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn token_theft_registered_client_is_sealed_and_bound_to_its_source() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let secrets = secrets();
    let source = new_source(&mut conn, "https://grafana.example/mcp").await;
    let other_source = new_source(&mut conn, "https://grafana.example/mcp").await;

    mcp_oauth::set_client(&mut conn, &secrets, &source, &client())
        .await
        .unwrap();
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT oauth_client FROM mcp_server WHERE id = $1")
        .bind(&source)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert!(!contains(&sealed, "client-secret-do-not-leak"));
    let opened = mcp_oauth::client(&mut conn, &secrets, &source)
        .await
        .unwrap()
        .expect("client opens on its own source");
    assert_eq!(
        opened.client_secret.as_deref(),
        Some("client-secret-do-not-leak")
    );

    sqlx::query("UPDATE mcp_server SET oauth_client = $2 WHERE id = $1")
        .bind(&other_source)
        .bind(&sealed)
        .execute(&mut *conn)
        .await
        .unwrap();
    assert!(
        mcp_oauth::client(&mut conn, &secrets, &other_source)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn deleting_the_source_or_the_user_removes_their_tokens() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let secrets = secrets();
    let source = new_source(&mut conn, "https://grafana.example/mcp").await;
    let kept_source = new_source(&mut conn, "https://grafana.example/mcp").await;
    let leaving = user(&mut conn).await;
    let staying = user(&mut conn).await;
    for (src, owner) in [
        (&source, None),
        (&source, Some(leaving)),
        (&kept_source, Some(leaving)),
        (&kept_source, Some(staying)),
    ] {
        mcp_oauth::save_token(&mut conn, &secrets, src, owner, "{}", None)
            .await
            .unwrap();
    }

    sqlx::query("DELETE FROM app_user WHERE id = $1")
        .bind(leaving)
        .execute(&mut *conn)
        .await
        .unwrap();
    assert_eq!(token_count(&mut conn, &source).await, 1);
    assert_eq!(token_count(&mut conn, &kept_source).await, 1);
    assert!(
        mcp_oauth::token(&mut conn, &secrets, &kept_source, Some(staying))
            .await
            .unwrap()
            .is_some()
    );

    assert!(mcp_servers::delete(&mut conn, &source).await.unwrap());
    assert_eq!(token_count(&mut conn, &source).await, 0);
    assert_eq!(token_count(&mut conn, &kept_source).await, 1);
}

async fn connect_source(conn: &mut PgConnection, secrets: &SecretBox, source: &str, owner: Uuid) {
    mcp_oauth::set_client(conn, secrets, source, &client())
        .await
        .unwrap();
    for user in [None, Some(owner)] {
        mcp_oauth::save_token(conn, secrets, source, user, "{}", None)
            .await
            .unwrap();
    }
}

fn change<'a>(url: &'a str, oauth: bool) -> mcp_servers::ServerUpdate<'a> {
    mcp_servers::ServerUpdate {
        name: "Renamed",
        url,
        enabled: true,
        allowed_tools: None,
        fan_out: None,
        headers: mcp_servers::HeadersChange::Keep,
        oauth,
    }
}

#[tokio::test]
async fn a_url_or_auth_change_clears_the_client_and_every_token() {
    let pool = pool().await;
    let mut conn = pool.acquire().await.unwrap();
    let secrets = secrets();
    let url = "https://grafana.example/mcp";
    let source = new_source(&mut conn, url).await;
    let owner = user(&mut conn).await;
    connect_source(&mut conn, &secrets, &source, owner).await;
    assert!(
        mcp_servers::update(&mut conn, &source, &change(url, true))
            .await
            .unwrap()
    );
    assert_eq!(
        token_count(&mut conn, &source).await,
        2,
        "a rename keeps them"
    );
    assert!(
        mcp_oauth::client(&mut conn, &secrets, &source)
            .await
            .unwrap()
            .is_some()
    );

    assert!(
        mcp_servers::update(
            &mut conn,
            &source,
            &change("https://other.example/mcp", true)
        )
        .await
        .unwrap()
    );
    assert_eq!(token_count(&mut conn, &source).await, 0);
    assert!(
        mcp_oauth::client(&mut conn, &secrets, &source)
            .await
            .unwrap()
            .is_none()
    );

    connect_source(&mut conn, &secrets, &source, owner).await;
    assert!(
        mcp_servers::update(
            &mut conn,
            &source,
            &change("https://other.example/mcp", false)
        )
        .await
        .unwrap()
    );
    assert_eq!(token_count(&mut conn, &source).await, 0);
    assert!(
        mcp_oauth::client(&mut conn, &secrets, &source)
            .await
            .unwrap()
            .is_none()
    );
}

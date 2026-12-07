//! The browser connect of an OAuth MCP source, in two steps that may run on different replicas:
//! `start` builds the authorization URL, `finish` exchanges the code. rmcp does the protocol
//! (metadata discovery, dynamic registration, PKCE S256, issuer check); the caller keeps the
//! pending state and the registered client between the two steps.

use std::sync::Arc;

use anyhow::Context;
pub use rmcp::transport::auth::CredentialStore;
use rmcp::transport::auth::{
    AuthorizationManager, InMemoryStateStore, OAuthClientConfig, StateStore,
    StoredAuthorizationState,
};

use crate::mcp::ArcStore;

pub use async_trait::async_trait;
pub use rmcp::transport::auth::{AuthError, CredentialRefreshGuard, StoredCredentials};

/// The client name shown by the authorization server on its consent page.
const CLIENT_NAME: &str = "Basile";

/// A client registered at the source's authorization server.
#[derive(Clone)]
pub struct Client {
    pub client_id: String,
    pub client_secret: Option<String>,
    pub scopes: Vec<String>,
}

/// A started connect.
pub struct Started {
    /// Where to send the browser.
    pub authorization_url: String,
    /// The OAuth `state` parameter of that URL.
    pub state: String,
    /// The PKCE verifier and expected issuer, as JSON, to hand back to `finish`. Secret.
    pub pending: String,
    /// Set when a client was registered by this call; the caller stores it.
    pub registered: Option<Client>,
}

/// Private ranges are allowed, as for a source URL an admin enters; rmcp still refuses
/// loopback, link-local (instance metadata), multicast and reserved addresses.
async fn manager(source_url: &str) -> anyhow::Result<AuthorizationManager> {
    let mut manager = AuthorizationManager::new_allowing_private_addresses(source_url)
        .await
        .context("oauth: invalid source url")?;
    let resolution = manager
        .resolve_metadata()
        .await
        .context("oauth: no authorization metadata")?;
    manager.set_metadata(resolution.metadata);
    Ok(manager)
}

fn config(client: &Client, redirect_uri: &str) -> OAuthClientConfig {
    let config =
        OAuthClientConfig::new(&client.client_id, redirect_uri).with_scopes(client.scopes.clone());
    match &client.client_secret {
        Some(secret) => config.with_client_secret(secret),
        None => config,
    }
}

/// Whether the source publishes OAuth metadata, so the UI can offer to switch it to OAuth.
pub async fn offered(source_url: &str) -> bool {
    manager(source_url).await.is_ok()
}

/// Build the authorization URL, registering a client first when `client` is `None`.
pub async fn start(
    source_url: &str,
    redirect_uri: &str,
    client: Option<Client>,
) -> anyhow::Result<Started> {
    let mut manager = manager(source_url).await?;
    let states = InMemoryStateStore::new();
    manager.set_state_store(states.clone());
    let scopes = manager.select_initial_scopes(&[]).await;
    let scope_refs: Vec<&str> = scopes.iter().map(String::as_str).collect();
    let registered = match client {
        Some(client) => {
            manager.configure_client(config(&client, redirect_uri))?;
            None
        }
        None => {
            let config = manager
                .register_client(CLIENT_NAME, redirect_uri, &scope_refs)
                .await
                .context("oauth: client registration refused")?;
            Some(Client {
                client_id: config.client_id,
                client_secret: config.client_secret,
                scopes: config.scopes,
            })
        }
    };
    let authorization_url = manager.get_authorization_url(&scope_refs).await?;
    let state = reqwest::Url::parse(&authorization_url)?
        .query_pairs()
        .find(|(name, _)| name == "state")
        .map(|(_, value)| value.into_owned())
        .context("oauth: authorization url without state")?;
    let stored = states
        .load(&state)
        .await?
        .context("oauth: authorization state not saved")?;
    Ok(Started {
        authorization_url,
        state,
        pending: serde_json::to_string(&stored)?,
        registered,
    })
}

/// Exchange the callback's `code` and save the credentials into `store`. `issuer` is the
/// callback's `iss` parameter (RFC 9207), checked against the one expected at start.
pub async fn finish(
    source_url: &str,
    redirect_uri: &str,
    client: &Client,
    pending: &str,
    callback: (&str, &str, Option<&str>),
    store: Arc<dyn CredentialStore>,
) -> anyhow::Result<()> {
    let (code, state, issuer) = callback;
    let mut manager = manager(source_url).await?;
    let states = InMemoryStateStore::new();
    let stored: StoredAuthorizationState = serde_json::from_str(pending)?;
    states.save(state, stored).await?;
    manager.set_state_store(states);
    manager.set_credential_store(ArcStore(store));
    manager.configure_client(config(client, redirect_uri))?;
    manager
        .exchange_code_for_token_with_issuer(code, state, issuer)
        .await
        .context("oauth: code exchange refused")?;
    Ok(())
}

//! OIDC discovery, authorization start, and token exchange.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use openidconnect::core::{CoreClient, CoreProviderMetadata, CoreResponseType};
use openidconnect::{
    AuthenticationFlow, AuthorizationCode, ClientId, ClientSecret, CsrfToken, EndpointMaybeSet,
    EndpointNotSet, EndpointSet, IssuerUrl, Nonce, PkceCodeChallenge, PkceCodeVerifier,
    RedirectUrl, Scope, TokenResponse, reqwest,
};
use serde::Serialize;

use crate::config::OidcConfig;

type Client = CoreClient<
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointMaybeSet,
    EndpointMaybeSet,
>;

/// Configured OIDC client.
pub struct Oidc {
    client: Client,
    http: reqwest::Client,
    scopes: Vec<String>,
    groups_claim: String,
}

impl Oidc {
    /// Discover provider metadata and build the OIDC client.
    pub async fn discover(cfg: &OidcConfig, redirect_url: String) -> anyhow::Result<Oidc> {
        let http = reqwest::ClientBuilder::new()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| anyhow::anyhow!("failed to build HTTP client: {e}"))?;

        let metadata =
            CoreProviderMetadata::discover_async(IssuerUrl::new(cfg.issuer_url.clone())?, &http)
                .await
                .map_err(|e| anyhow::anyhow!("OIDC discovery failed: {e}"))?;

        let client: Client = CoreClient::from_provider_metadata(
            metadata,
            ClientId::new(cfg.client_id.clone()),
            cfg.client_secret.clone().map(ClientSecret::new),
        )
        .set_redirect_uri(RedirectUrl::new(redirect_url)?);

        Ok(Self {
            client,
            http,
            scopes: cfg.scopes.clone(),
            groups_claim: cfg.groups_claim.clone(),
        })
    }

    /// Start an authorization-code login flow.
    pub fn start(&self) -> (openidconnect::url::Url, LoginState) {
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();

        let mut request = self
            .client
            .authorize_url(
                AuthenticationFlow::<CoreResponseType>::AuthorizationCode,
                CsrfToken::new_random,
                Nonce::new_random,
            )
            .set_pkce_challenge(challenge);

        for scope in &self.scopes {
            if scope != "openid" {
                request = request.add_scope(Scope::new(scope.clone()));
            }
        }

        let (auth_url, state, nonce) = request.url();

        (
            auth_url,
            LoginState {
                state: state.secret().clone(),
                verifier: verifier.secret().clone(),
                nonce: nonce.secret().clone(),
            },
        )
    }

    /// Complete an authorization-code login flow.
    pub async fn finish(&self, code: String, login: &LoginState) -> anyhow::Result<Identity> {
        let token = self
            .client
            .exchange_code(AuthorizationCode::new(code))
            .map_err(|e| anyhow::anyhow!("{e}"))?
            .set_pkce_verifier(PkceCodeVerifier::new(login.verifier.clone()))
            .request_async(&self.http)
            .await
            .map_err(|e| anyhow::anyhow!("token exchange failed: {e}"))?;

        let id_token = token
            .id_token()
            .ok_or_else(|| anyhow::anyhow!("IdP returned no ID token"))?;

        let claims = id_token
            .claims(
                &self.client.id_token_verifier(),
                &Nonce::new(login.nonce.clone()),
            )
            .map_err(|e| anyhow::anyhow!("invalid ID token: {e}"))?;

        let subject = claims.subject().as_str().to_string();
        let email = claims.email().map(|email| email.as_str().to_string());
        let name = claims
            .name()
            .and_then(|name| name.get(None))
            .map(|name| name.as_str().to_string())
            .or_else(|| {
                claims
                    .preferred_username()
                    .map(|username| username.as_str().to_string())
            })
            .or_else(|| email.clone())
            .unwrap_or(subject.clone());

        let groups = Self::groups_from_jwt(&id_token.to_string(), &self.groups_claim);

        Ok(Identity {
            subject,
            email,
            name,
            groups,
        })
    }

    /// Read a groups claim from an already verified ID token payload.
    pub fn groups_from_jwt(raw_jwt: &str, claim: &str) -> Vec<String> {
        let parts = raw_jwt.split('.').collect::<Vec<_>>();
        if parts.len() != 3 {
            return Vec::new();
        }

        let payload = parts[1].trim_end_matches('=');
        let bytes = match URL_SAFE_NO_PAD.decode(payload) {
            Ok(bytes) => bytes,
            Err(_) => return Vec::new(),
        };

        let value = match serde_json::from_slice::<serde_json::Value>(&bytes) {
            Ok(value) => value,
            Err(_) => return Vec::new(),
        };

        match value.get(claim) {
            Some(serde_json::Value::Array(items)) => items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect(),
            Some(serde_json::Value::String(item)) => vec![item.clone()],
            _ => Vec::new(),
        }
    }
}

/// Opaque state carried between login and callback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginState {
    pub state: String,
    pub verifier: String,
    pub nonce: String,
}

impl LoginState {
    /// Encode login state for a cookie.
    pub fn encode(&self) -> String {
        format!("{}.{}.{}", self.state, self.verifier, self.nonce)
    }

    /// Decode login state from a cookie.
    pub fn decode(value: &str) -> Option<LoginState> {
        let parts = value.split('.').collect::<Vec<_>>();
        if parts.len() != 3 || parts.iter().any(|part| part.is_empty()) {
            return None;
        }

        Some(LoginState {
            state: parts[0].to_string(),
            verifier: parts[1].to_string(),
            nonce: parts[2].to_string(),
        })
    }
}

/// Identity extracted from a verified ID token.
#[derive(Clone, Debug, Serialize)]
pub struct Identity {
    pub subject: String,
    pub email: Option<String>,
    pub name: String,
    pub groups: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unsigned_jwt(payload: &str) -> String {
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#);
        let payload = URL_SAFE_NO_PAD.encode(payload);
        format!("{header}.{payload}.signature")
    }

    #[test]
    fn groups_from_jwt_reads_array_claim() {
        let token = unsigned_jwt(r#"{"groups":["ops","admins"]}"#);
        assert_eq!(
            Oidc::groups_from_jwt(&token, "groups"),
            vec!["ops".to_string(), "admins".to_string()]
        );
    }

    #[test]
    fn groups_from_jwt_reads_string_claim() {
        let token = unsigned_jwt(r#"{"groups":"ops"}"#);
        assert_eq!(
            Oidc::groups_from_jwt(&token, "groups"),
            vec!["ops".to_string()]
        );
    }

    #[test]
    fn groups_from_jwt_missing_claim_is_empty() {
        let token = unsigned_jwt(r#"{"sub":"user"}"#);
        assert!(Oidc::groups_from_jwt(&token, "groups").is_empty());
    }
}

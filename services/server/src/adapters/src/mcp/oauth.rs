//! Direct MCP resource authorization; the external issuer owns OAuth and tokens.
use super::McpCaller;
mod introspection;
use crate::oidc::OidcConfig;
use axum::{
    Json, Router,
    body::Body,
    extract::State,
    http::{HeaderMap, HeaderValue, Request, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use introspection::IntrospectionVerifier;
use jsonwebtoken::{
    Algorithm, DecodingKey, Validation, decode, decode_header,
    jwk::{Jwk, JwkSet, KeyOperations, PublicKeyUse},
};
use openidconnect::{reqwest, url::Url};
use rdc_server_domain::PrincipalRef;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;

const METADATA_PATH: &str = "/.well-known/oauth-protected-resource/mcp";
const MAX_TOKEN_BYTES: usize = 16_384;
const MAX_PROVIDER_BYTES: usize = 65_536;
const KEY_LIFETIME: Duration = Duration::from_mins(5);
const REFRESH_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VerifyError {
    InvalidFormat,
    InvalidAlgorithm,
    InvalidSignature,
    InvalidAudience,
    InvalidIssuer,
    InvalidClaims,
    Expired,
    NotYetValid,
    InvalidToken,
    Inactive,
    IntrospectionFailed,
    Unavailable,
}

impl VerifyError {
    fn reason(self) -> &'static str {
        match self {
            Self::InvalidFormat => "invalid_token_format",
            Self::InvalidAlgorithm => "invalid_algorithm",
            Self::InvalidSignature => "invalid_signature",
            Self::InvalidAudience => "invalid_audience",
            Self::InvalidIssuer => "invalid_issuer",
            Self::InvalidClaims => "invalid_claims",
            Self::Expired => "expired",
            Self::NotYetValid => "not_yet_valid",
            Self::InvalidToken => "invalid_token",
            Self::Inactive => "inactive",
            Self::IntrospectionFailed => "introspection_failed",
            Self::Unavailable => "provider_unavailable",
        }
    }

    fn from_jwt(error: &jsonwebtoken::errors::Error) -> Self {
        use jsonwebtoken::errors::ErrorKind;
        match error.kind() {
            ErrorKind::ExpiredSignature => Self::Expired,
            ErrorKind::ImmatureSignature => Self::NotYetValid,
            ErrorKind::InvalidAudience => Self::InvalidAudience,
            ErrorKind::InvalidIssuer => Self::InvalidIssuer,
            ErrorKind::InvalidSignature => Self::InvalidSignature,
            ErrorKind::InvalidAlgorithm => Self::InvalidAlgorithm,
            ErrorKind::MissingRequiredClaim(_) | ErrorKind::InvalidSubject => Self::InvalidClaims,
            _ => Self::InvalidToken,
        }
    }
}

#[derive(Deserialize)]
struct ProviderMetadata {
    issuer: String,
    jwks_uri: String,
}

struct CachedKeys {
    fetched: Instant,
    keys: JwkSet,
}

#[derive(Default)]
struct KeyCache {
    last_attempt: Option<Instant>,
    current: Option<CachedKeys>,
}

/// OAuth resource with an explicitly configured ZITADEL project audience,
/// or the existing public client ID for same-project compatibility.
pub struct McpOAuth {
    issuer: String,
    origin: String,
    host: String,
    audience: String,
    scopes: Vec<String>,
    challenge: HeaderValue,
    invalid_challenge: HeaderValue,
    http: reqwest::Client,
    cache: Mutex<KeyCache>,
    introspection: Option<IntrospectionVerifier>,
}

fn valid_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 255
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.@".contains(&c))
}

fn optional_resource_setting(name: &str) -> Result<Option<String>, &'static str> {
    match std::env::var(name) {
        Ok(value) => Ok((!value.is_empty()).then_some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err("MCP resource configuration must be UTF-8"),
    }
}

async fn read_provider_response<T: serde::de::DeserializeOwned>(
    mut response: reqwest::Response,
    error: VerifyError,
) -> Result<T, VerifyError> {
    if !response.status().is_success()
        || response
            .content_length()
            .is_some_and(|n| n > MAX_PROVIDER_BYTES as u64)
    {
        return Err(error);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| error)? {
        if body.len().saturating_add(chunk.len()) > MAX_PROVIDER_BYTES {
            return Err(error);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| error)
}

impl McpOAuth {
    /// Build the MCP resource from validated public OIDC settings.
    ///
    /// # Errors
    /// Invalid resource identifiers or HTTP client configuration are rejected.
    pub fn new(config: &OidcConfig, project_audience: Option<&str>) -> Result<Self, &'static str> {
        // DCR clients may belong to a different project. Request and verify the
        // intended resource project, not the dynamically registered client.
        let audience = project_audience
            .unwrap_or_else(|| config.client_id())
            .to_owned();
        if !valid_identifier(&audience)
            || project_audience.is_some_and(|id| id == config.client_id() || id.contains('@'))
        {
            return Err("invalid RDC OAuth audience");
        }
        let origin = config.origin().to_owned();
        let host = origin
            .strip_prefix("https://")
            .ok_or("invalid MCP public origin")?
            .to_owned();
        // Match the standard OIDC scopes used by the ChatGPT host and the
        // working Briareus gateway. RDC uses issuer/subject and device grants,
        // not profile/email claims or Briareus node roles, for authorization.
        let mut scopes: Vec<String> = ["openid", "profile", "email", "offline_access"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        if let Some(project) = project_audience {
            scopes.push(format!("urn:zitadel:iam:org:project:id:{project}:aud"));
        }
        let challenge = format!(
            "Bearer scope=\"{}\", resource_metadata=\"{origin}{METADATA_PATH}\"",
            scopes.join(" ")
        );
        let invalid_challenge =
            HeaderValue::from_str(&format!("{challenge}, error=\"invalid_token\""))
                .map_err(|_| "invalid MCP OAuth challenge")?;
        let challenge =
            HeaderValue::from_str(&challenge).map_err(|_| "invalid MCP OAuth challenge")?;
        let http = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|_| "could not initialize OAuth HTTP client")?;
        Ok(Self {
            issuer: config.issuer().to_owned(),
            origin,
            host,
            audience,
            scopes,
            challenge,
            invalid_challenge,
            http,
            cache: Mutex::new(KeyCache::default()),
            introspection: None,
        })
    }

    /// Select the resource verification path from its independent credentials.
    ///
    /// # Errors
    /// Invalid machine application keys, legacy Basic credentials, or resource
    /// settings without the public OIDC configuration are rejected.
    pub fn from_environment(config: Option<&OidcConfig>) -> Result<Option<Self>, &'static str> {
        let project_audience = optional_resource_setting("OIDC_AUDIENCE")?;
        let machine_key = optional_resource_setting("MACHINE_OAUTH_CLIENT_JWT_CREDENTIAL")?;
        // Never silently downgrade a stale Basic deployment to JWT-only mode.
        if optional_resource_setting("MACHINE_OAUTH_CLIENT_ID")?.is_some()
            || optional_resource_setting("MACHINE_OAUTH_CLIENT_SECRET")?.is_some()
        {
            return Err(
                "legacy Machine OAuth credentials must be replaced with MACHINE_OAUTH_CLIENT_JWT_CREDENTIAL",
            );
        }
        let Some(config) = config else {
            if project_audience.is_some() || machine_key.is_some() {
                return Err(
                    "MCP audience and resource credentials require public OIDC configuration",
                );
            }
            return Ok(None);
        };
        let auth = Self::from_resource_settings(
            config,
            project_audience.as_deref(),
            machine_key.as_deref(),
        )?;
        if auth.introspection.is_some() {
            tracing::info!(
                verification = "introspection",
                client_authentication = "private_key_jwt",
                "MCP OAuth verification configured"
            );
        } else {
            tracing::info!(
                verification = "jwt",
                "MCP OAuth verification configured; opaque tokens require resource credentials"
            );
        }
        Ok(Some(auth))
    }

    fn from_resource_settings(
        config: &OidcConfig,
        project_audience: Option<&str>,
        machine_key: Option<&str>,
    ) -> Result<Self, &'static str> {
        let mut auth = Self::new(config, project_audience)?;
        // An explicitly configured project audience selects the deployed DCR
        // profile, which must not lose introspection on a missed secret migration.
        if project_audience.is_some() && machine_key.is_none() {
            return Err("MCP project audience requires MACHINE_OAUTH_CLIENT_JWT_CREDENTIAL");
        }
        if let Some(key_json) = machine_key {
            let verifier = IntrospectionVerifier::new(key_json, &auth.issuer)?;
            if verifier.client_id() == config.client_id()
                || project_audience == Some(verifier.client_id())
            {
                return Err(
                    "MCP resource client must be distinct from the public OIDC client and project audience",
                );
            }
            auth.introspection = Some(verifier);
        }
        Ok(auth)
    }

    pub(super) fn host(&self) -> &str {
        &self.host
    }

    pub(super) fn origin(&self) -> &str {
        &self.origin
    }

    fn validate_headers(&self, headers: &HeaderMap) -> Result<(), StatusCode> {
        let mut hosts = headers.get_all(header::HOST).iter();
        if hosts.next().and_then(|v| v.to_str().ok()) != Some(self.host.as_str())
            || hosts.next().is_some()
        {
            return Err(StatusCode::MISDIRECTED_REQUEST);
        }
        let mut origins = headers.get_all(header::ORIGIN).iter();
        if origins
            .next()
            .is_some_and(|v| v.to_str().ok() != Some(self.origin.as_str()))
            || origins.next().is_some()
        {
            return Err(StatusCode::FORBIDDEN);
        }
        Ok(())
    }

    fn metadata(&self) -> Value {
        json!({
            "resource": format!("{}/mcp", self.origin),
            "authorization_servers": [&self.issuer],
            "scopes_supported": self.scopes,
            "bearer_methods_supported": ["header"],
            "resource_name": "Remote Device Commander",
        })
    }

    pub(super) fn protect(self, routes: Router) -> Router {
        let state = Arc::new(self);
        let protected = routes.layer(middleware::from_fn_with_state(state.clone(), authenticate));
        let metadata = Router::new()
            .route(METADATA_PATH, get(resource_metadata))
            .route(
                "/.well-known/oauth-protected-resource",
                get(resource_metadata),
            )
            .with_state(state);
        protected.merge(metadata)
    }

    fn unauthorized(&self, invalid_token: bool) -> Response {
        let challenge = if invalid_token {
            &self.invalid_challenge
        } else {
            &self.challenge
        };
        (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, challenge.clone())],
        )
            .into_response()
    }

    async fn read_provider<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
    ) -> Result<T, VerifyError> {
        let response = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|_| VerifyError::Unavailable)?;
        read_provider_response(response, VerifyError::Unavailable).await
    }

    async fn fetch_keys(&self) -> Result<JwkSet, VerifyError> {
        let metadata: ProviderMetadata = self
            .read_provider(&format!(
                "{}/.well-known/openid-configuration",
                self.issuer.trim_end_matches('/')
            ))
            .await?;
        if metadata.issuer != self.issuer {
            return Err(VerifyError::Unavailable);
        }
        let uri = Url::parse(&metadata.jwks_uri).map_err(|_| VerifyError::Unavailable)?;
        if uri.scheme() != "https"
            || uri.host_str().is_none()
            || !uri.username().is_empty()
            || uri.password().is_some()
            || uri.fragment().is_some()
            || uri.query().is_some()
        {
            return Err(VerifyError::Unavailable);
        }
        let keys: JwkSet = self.read_provider(uri.as_str()).await?;
        if keys.keys.is_empty() || keys.keys.len() > 32 {
            return Err(VerifyError::Unavailable);
        }
        Ok(keys)
    }

    async fn key(&self, kid: &str) -> Result<Jwk, VerifyError> {
        let mut cache = self.cache.lock().await;
        let fresh = cache
            .current
            .as_ref()
            .filter(|entry| entry.fetched.elapsed() < KEY_LIFETIME);
        if let Some(key) = fresh.and_then(|entry| unique_key(&entry.keys, kid)) {
            return Ok(key);
        }
        if cache
            .last_attempt
            .is_some_and(|attempt| attempt.elapsed() < REFRESH_INTERVAL)
        {
            return Err(if fresh.is_some() {
                VerifyError::InvalidSignature
            } else {
                VerifyError::Unavailable
            });
        }
        cache.last_attempt = Some(Instant::now());
        let keys = self.fetch_keys().await?;
        let key = unique_key(&keys, kid);
        cache.current = Some(CachedKeys {
            fetched: Instant::now(),
            keys,
        });
        key.ok_or(VerifyError::InvalidSignature)
    }

    async fn verify(&self, token: &str) -> Result<PrincipalRef, VerifyError> {
        if token.is_empty() || token.len() > MAX_TOKEN_BYTES {
            return Err(VerifyError::InvalidFormat);
        }
        if let Some(verifier) = &self.introspection {
            return verifier.verify(self, token).await;
        }
        let header = decode_header(token).map_err(|_| VerifyError::InvalidFormat)?;
        if header.alg != Algorithm::RS256 {
            return Err(VerifyError::InvalidAlgorithm);
        }
        let kid = header
            .kid
            .as_deref()
            .filter(|v| !v.is_empty() && v.len() <= 255)
            .ok_or(VerifyError::InvalidFormat)?;
        let jwk = self.key(kid).await?;
        self.verify_signed(token, &jwk)
    }

    fn verify_signed(&self, token: &str, jwk: &Jwk) -> Result<PrincipalRef, VerifyError> {
        if !valid_signing_key(jwk) {
            return Err(VerifyError::InvalidSignature);
        }
        let key = DecodingKey::from_jwk(jwk).map_err(|_| VerifyError::InvalidSignature)?;
        let mut validation = Validation::new(Algorithm::RS256);
        validation.leeway = 0;
        validation.validate_nbf = true;
        validation.set_issuer(&[self.issuer.as_str()]);
        validation.set_audience(&[self.audience.as_str()]);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub", "nbf"]);
        let claims = decode::<Value>(token, &key, &validation)
            .map_err(|error| VerifyError::from_jwt(&error))?
            .claims;
        self.principal(&claims)
    }

    fn principal(&self, claims: &Value) -> Result<PrincipalRef, VerifyError> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| VerifyError::Unavailable)?
            .as_secs();
        if !valid_access_claims(claims, now) {
            return Err(VerifyError::InvalidClaims);
        }
        let subject = claims
            .get("sub")
            .and_then(Value::as_str)
            .ok_or(VerifyError::InvalidClaims)?;
        PrincipalRef::new(self.issuer.clone(), subject.to_owned())
            .map_err(|_| VerifyError::InvalidClaims)
    }
}

fn unique_key(keys: &JwkSet, kid: &str) -> Option<Jwk> {
    let mut matching = keys
        .keys
        .iter()
        .filter(|key| key.common.key_id.as_deref() == Some(kid));
    let key = matching.next()?;
    matching.next().is_none().then(|| key.clone())
}

fn valid_signing_key(jwk: &Jwk) -> bool {
    jwk.common
        .public_key_use
        .as_ref()
        .is_none_or(|purpose| *purpose == PublicKeyUse::Signature)
        && jwk
            .common
            .key_operations
            .as_ref()
            .is_none_or(|ops| ops.contains(&KeyOperations::Verify))
        && jwk
            .common
            .key_algorithm
            .is_none_or(|alg| alg.to_string() == "RS256")
}

fn valid_access_claims(claims: &Value, now: u64) -> bool {
    // ZITADEL's JWT access profile includes jti and nbf; its ID token does not.
    // Reject ID-only claims and exchanged/delegated identities explicitly.
    let access_id = claims
        .get("jti")
        .and_then(Value::as_str)
        .is_some_and(|v| !v.is_empty());
    let time = claims
        .get("iat")
        .and_then(Value::as_u64)
        .is_some_and(|v| v <= now)
        && claims
            .get("nbf")
            .and_then(Value::as_u64)
            .is_some_and(|v| v <= now)
        && claims
            .get("exp")
            .and_then(Value::as_u64)
            .is_some_and(|v| v > now);
    let identity_only = [
        "nonce",
        "auth_time",
        "amr",
        "acr",
        "at_hash",
        "c_hash",
        "sid",
        "act",
    ]
    .iter()
    .any(|name| claims.get(name).is_some());
    access_id && time && valid_authorized_client(claims) && !identity_only
}

fn valid_authorized_client(claims: &Value) -> bool {
    let Some(client) = claims
        .get("azp")
        .or_else(|| claims.get("client_id"))
        .and_then(Value::as_str)
        .filter(|value| valid_identifier(value))
    else {
        return false;
    };
    // The issuing client must also be an audience member. A conflicting
    // client_id/azp is invalid; neither claim grants device access.
    let consistent = claims.get("azp").is_none_or(|v| v.as_str() == Some(client))
        && claims
            .get("client_id")
            .is_none_or(|v| v.as_str() == Some(client));
    consistent && audience_contains(claims, client)
}

fn audience_contains(claims: &Value, expected: &str) -> bool {
    match claims.get("aud") {
        Some(Value::String(value)) => value == expected,
        Some(Value::Array(values)) => {
            values.iter().all(Value::is_string)
                && values.iter().any(|value| value.as_str() == Some(expected))
        }
        _ => false,
    }
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let (scheme, token) = values.next()?.to_str().ok()?.split_once(' ')?;
    (values.next().is_none()
        && scheme.eq_ignore_ascii_case("Bearer")
        && !token.is_empty()
        && !token.bytes().any(|c| c.is_ascii_whitespace() || c == b','))
    .then_some(token)
}

async fn resource_metadata(State(auth): State<Arc<McpOAuth>>, headers: HeaderMap) -> Response {
    if let Err(status) = auth.validate_headers(&headers) {
        return status.into_response();
    }
    Json(auth.metadata()).into_response()
}

async fn authenticate(
    State(auth): State<Arc<McpOAuth>>,
    mut request: Request<Body>,
    next: Next,
) -> Response {
    if let Err(status) = auth.validate_headers(request.headers()) {
        return status.into_response();
    }
    let Some(token) = bearer(request.headers()) else {
        return auth.unauthorized(false);
    };
    match auth.verify(token).await {
        Ok(principal) => {
            request.extensions_mut().insert(McpCaller(principal));
            next.run(request).await
        }
        Err(error) => rejected(&auth, error),
    }
}

fn rejected(auth: &McpOAuth, error: VerifyError) -> Response {
    tracing::warn!(reason = error.reason(), "MCP OAuth request rejected");
    match error {
        VerifyError::Unavailable | VerifyError::IntrospectionFailed => {
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
        _ => auth.unauthorized(true),
    }
}

#[cfg(test)]
mod tests;

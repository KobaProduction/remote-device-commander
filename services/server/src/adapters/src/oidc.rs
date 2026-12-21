//! External OIDC Authorization Code + PKCE for the same-origin browser BFF.
//! Provider credentials and authorization codes never enter Vue state.
use std::{
    collections::BTreeMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use openidconnect::{
    AccessTokenHash, AuthorizationCode, ClaimsVerificationError, ClientId, CsrfToken,
    EndpointMaybeSet, EndpointNotSet, EndpointSet, IssuerUrl, Nonce, OAuth2TokenResponse,
    PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, RequestTokenError,
    SignatureVerificationError, TokenResponse,
    core::{
        CoreAuthPrompt, CoreAuthenticationFlow, CoreClient, CoreProviderMetadata, CoreTokenResponse,
    },
    reqwest,
};
use rdc_server_domain::PrincipalRef;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Public OIDC configuration supplied by the server deployment.
/// The external provider is never hard-coded and the browser needs no OIDC settings.
#[derive(Clone)]
pub struct OidcConfig {
    issuer: String,
    client_id: String,
    origin: String,
}
impl OidcConfig {
    /// Constructs validated public OIDC settings; the server owns the callback.
    ///
    /// # Errors
    /// Returns a configuration error for insecure/non-origin URLs or missing IDs.
    pub fn new(issuer: String, client_id: String, origin: String) -> Result<Self, &'static str> {
        let issuer_url =
            openidconnect::url::Url::parse(&issuer).map_err(|_| "invalid OIDC issuer")?;
        if issuer_url.scheme() != "https"
            || issuer_url.host_str().is_none()
            || !issuer_url.username().is_empty()
            || issuer_url.password().is_some()
            || issuer_url.fragment().is_some()
            || issuer_url.query().is_some()
        {
            return Err("OIDC issuer must be an HTTPS URL without credentials or query");
        }
        let origin_url =
            openidconnect::url::Url::parse(&origin).map_err(|_| "invalid RDC public origin")?;
        if origin_url.scheme() != "https"
            || origin_url.origin().ascii_serialization() != origin
            || origin_url.host_str().is_none()
        {
            return Err("RDC public origin must be an exact HTTPS origin");
        }
        if client_id.is_empty() || client_id.len() > 255 || client_id.chars().any(char::is_control)
        {
            return Err("OIDC client ID must be a bounded nonempty string");
        }
        Ok(Self {
            issuer,
            client_id,
            origin,
        })
    }

    /// Validates public provider metadata from Coolify's service environment.
    /// Both OIDC settings are optional for the autonomous Bearer-only startup;
    /// a partially configured provider must fail closed rather than accept login.
    ///
    /// # Errors
    /// Missing, invalid, or insecure provider details are rejected.
    pub fn from_public_settings(
        issuer: Option<String>,
        client_id: Option<String>,
        managed_origin: Option<String>,
    ) -> Result<Option<Self>, &'static str> {
        let issuer = issuer.filter(|value| !value.is_empty());
        let client_id = client_id.filter(|value| !value.is_empty());
        match (issuer, client_id) {
            (None, None) => Ok(None),
            (Some(issuer), Some(client_id)) => Self::new(
                issuer,
                client_id,
                managed_origin
                    .filter(|value| !value.is_empty())
                    .ok_or("Coolify SERVICE_URL_SERVER is required for browser OIDC")?,
            )
            .map(Some),
            _ => Err("OIDC_ISSUER_URL and OIDC_CLIENT_ID must be configured together"),
        }
    }

    /// Reads public identity settings provided by Coolify, not from a custom file.
    /// The provider does not need its administrative token during browser login.
    ///
    /// # Errors
    /// Non-Unicode, partial and insecure settings fail server initialization.
    pub fn from_environment() -> Result<Option<Self>, &'static str> {
        fn optional_setting(name: &str) -> Result<Option<String>, &'static str> {
            match std::env::var(name) {
                Ok(value) => Ok(Some(value)),
                Err(std::env::VarError::NotPresent) => Ok(None),
                Err(std::env::VarError::NotUnicode(_)) => Err("OIDC configuration must be UTF-8"),
            }
        }
        Self::from_public_settings(
            optional_setting("OIDC_ISSUER_URL")?,
            optional_setting("OIDC_CLIENT_ID")?,
            optional_setting("SERVICE_URL_SERVER")?,
        )
    }

    /// Exact externally validated origin used for CSRF and redirects.
    #[must_use]
    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// Public issuer used for local identity registration.
    #[must_use]
    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    /// Provider-issued, public client identifier.
    #[must_use]
    pub fn client_id(&self) -> &str {
        &self.client_id
    }
}

/// Public authentication error; error responses never include provider payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OidcError {
    /// Invalid, expired, duplicated or browser-unbound login transaction.
    Unauthenticated,
    /// Provider cannot be reached, is invalid or failed token validation.
    ProviderUnavailable,
    /// Bounded login transaction store cannot admit another login.
    CapacityExceeded,
}

// Never format SDK errors: their payloads can include token bodies, claims or credentials.
fn reject_identity(reason: &'static str) -> OidcError {
    tracing::warn!(stage = "id_token", reason, "OIDC identity rejected");
    OidcError::Unauthenticated
}

fn claims_failure_reason(error: &ClaimsVerificationError) -> &'static str {
    match error {
        ClaimsVerificationError::Expired(_) => "expired",
        ClaimsVerificationError::InvalidAudience(_) => "invalid_audience",
        ClaimsVerificationError::InvalidIssuer(_) => "invalid_issuer",
        ClaimsVerificationError::InvalidNonce(_) => "invalid_nonce",
        ClaimsVerificationError::InvalidSubject(_) => "invalid_subject",
        ClaimsVerificationError::SignatureVerification(
            SignatureVerificationError::NoMatchingKey,
        ) => "signing_key_not_found",
        ClaimsVerificationError::SignatureVerification(_) => "invalid_signature",
        _ => "invalid_claims",
    }
}

/// The verified subject returned by the provider after a one-time callback.
pub struct VerifiedIdentity {
    /// Stable (issuer, subject), never email or display name as a grant key.
    pub principal: PrincipalRef,
    /// ID token expiration; it limits the locally issued BFF session.
    pub expires_unix_ms: u64,
    /// Optional non-secret pairing locator bound to the consumed login transaction.
    pub pairing_uuid: Option<uuid::Uuid>,
}

/// An authorization redirect and its browser-bound, short-lived login cookie.
pub struct StartedLogin {
    /// HTTPS authorization URL generated with fresh PKCE, state and nonce.
    pub authorization_url: String,
    /// Opaque 256-bit browser cookie used only for this login transaction.
    pub login_cookie: String,
}
struct PendingLogin {
    cookie_hash: [u8; 32],
    nonce: Nonce,
    verifier: PkceCodeVerifier,
    started: Instant,
    pairing_uuid: Option<uuid::Uuid>,
}

struct PendingLogins {
    records: Mutex<BTreeMap<String, PendingLogin>>,
    capacity: usize,
}
impl PendingLogins {
    fn new(capacity: usize) -> Self {
        Self {
            records: Mutex::new(BTreeMap::new()),
            capacity,
        }
    }

    fn insert(&self, state: String, pending: PendingLogin) -> Result<(), OidcError> {
        let mut records = self
            .records
            .lock()
            .map_err(|_| OidcError::ProviderUnavailable)?;
        records.retain(|_, record| record.started.elapsed() < Duration::from_mins(10));
        if records.len() >= self.capacity {
            return Err(OidcError::CapacityExceeded);
        }
        records.insert(state, pending);
        Ok(())
    }

    fn consume(&self, state: &str, cookie: &str) -> Result<PendingLogin, OidcError> {
        if state.len() > 256 || cookie.len() > 256 || state.is_empty() || cookie.is_empty() {
            return Err(OidcError::Unauthenticated);
        }
        let mut records = self
            .records
            .lock()
            .map_err(|_| OidcError::ProviderUnavailable)?;
        let pending = records.remove(state).ok_or(OidcError::Unauthenticated)?;
        let cookie_hash: [u8; 32] = Sha256::digest(cookie.as_bytes()).into();
        if pending.started.elapsed() >= Duration::from_mins(10)
            || !bool::from(pending.cookie_hash.ct_eq(&cookie_hash))
        {
            return Err(OidcError::Unauthenticated);
        }
        Ok(pending)
    }
}

/// Bounded issuer-specific OIDC login state, without a provider admin token.
pub struct OidcFlow {
    config: OidcConfig,
    client: CoreClient<
        EndpointSet,
        EndpointNotSet,
        EndpointNotSet,
        EndpointNotSet,
        EndpointSet,
        EndpointMaybeSet,
    >,
    http: reqwest::Client,
    pending: PendingLogins,
}
impl OidcFlow {
    /// Verifies HTTPS discovery and configures a public OIDC client with no secret.
    ///
    /// # Errors
    /// Rejects invalid metadata, inaccessible issuer and client configuration.
    pub async fn connect(config: OidcConfig) -> Result<Self, OidcError> {
        let http = reqwest::ClientBuilder::new()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|_| OidcError::ProviderUnavailable)?;
        let issuer =
            IssuerUrl::new(config.issuer.clone()).map_err(|_| OidcError::ProviderUnavailable)?;
        let metadata = CoreProviderMetadata::discover_async(issuer, &http)
            .await
            .map_err(|_| OidcError::ProviderUnavailable)?;
        Self::from_metadata(config, http, metadata)
    }

    fn from_metadata(
        config: OidcConfig,
        http: reqwest::Client,
        metadata: CoreProviderMetadata,
    ) -> Result<Self, OidcError> {
        let token_url = metadata
            .token_endpoint()
            .cloned()
            .ok_or(OidcError::ProviderUnavailable)?;
        if !token_url.as_str().starts_with("https://") {
            return Err(OidcError::ProviderUnavailable);
        }
        let redirect_uri = RedirectUrl::new(format!("{}/auth/callback", config.origin))
            .map_err(|_| OidcError::ProviderUnavailable)?;
        let client = CoreClient::from_provider_metadata(
            metadata,
            ClientId::new(config.client_id.clone()),
            None,
        )
        .set_redirect_uri(redirect_uri)
        .set_token_uri(token_url);
        Ok(Self {
            config,
            client,
            http,
            pending: PendingLogins::new(64),
        })
    }

    /// Creates a one-use PKCE transaction bound to an opaque browser cookie.
    ///
    /// # Errors
    /// Rejects exhausted login capacity or failed secure random generation.
    pub fn start(&self) -> Result<StartedLogin, OidcError> {
        self.start_for_pairing(None)
    }

    /// Starts browser login with an optional same-origin pairing return locator.
    ///
    /// # Errors
    /// Rejects exhausted login capacity or invalid locator.
    pub fn start_for_pairing(
        &self,
        pairing_uuid: Option<uuid::Uuid>,
    ) -> Result<StartedLogin, OidcError> {
        if pairing_uuid.is_some_and(|id| id.is_nil()) {
            return Err(OidcError::Unauthenticated);
        }
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (url, state, nonce) = self
            .client
            .authorize_url(
                CoreAuthenticationFlow::AuthorizationCode,
                CsrfToken::new_random,
                Nonce::new_random,
            )
            // The OIDC library already adds openid; no profile claims are consumed.
            .set_pkce_challenge(challenge)
            .add_prompt(CoreAuthPrompt::SelectAccount)
            .url();
        let login_cookie = CsrfToken::new_random().secret().clone();
        let pending = PendingLogin {
            cookie_hash: Sha256::digest(login_cookie.as_bytes()).into(),
            nonce,
            verifier,
            started: Instant::now(),
            pairing_uuid,
        };
        self.pending.insert(state.secret().clone(), pending)?;
        Ok(StartedLogin {
            authorization_url: url.to_string(),
            login_cookie,
        })
    }

    /// Consume a provider-denied browser transaction without exchanging a code.
    pub(crate) fn cancel(&self, state: &str, login_cookie: &str) -> Result<(), OidcError> {
        self.pending.consume(state, login_cookie).map(|_| ())
    }

    /// Consumes state before contacting the token endpoint and verifies the
    /// signature, issuer, audience, expiration, nonce and optional access hash.
    ///
    /// # Errors
    /// Rejects replay/mismatched browser state or any unverifiable ID token.
    #[tracing::instrument(name = "oidc.code_exchange", skip_all)]
    pub async fn finish(
        &self,
        state: &str,
        code: &str,
        login_cookie: &str,
    ) -> Result<VerifiedIdentity, OidcError> {
        let pending = self.pending.consume(state, login_cookie).inspect_err(|error| {
            tracing::warn!(stage = "login_transaction", reason = ?error, "OIDC transaction rejected");
        })?;
        if code.is_empty() || code.len() > 8_192 {
            tracing::warn!(
                stage = "code_exchange",
                reason = "invalid_code",
                "OIDC transaction rejected"
            );
            return Err(OidcError::Unauthenticated);
        }
        let token = self
            .client
            .exchange_code(AuthorizationCode::new(code.to_owned()))
            .set_pkce_verifier(pending.verifier)
            .request_async(&self.http)
            .await
            .map_err(|error| {
                let reason = match error {
                    RequestTokenError::ServerResponse(_) => "provider_rejected",
                    RequestTokenError::Request(_) => "transport_failed",
                    RequestTokenError::Parse(_, _) => "invalid_token_response",
                    RequestTokenError::Other(_) => "unexpected_response",
                };
                tracing::warn!(
                    stage = "code_exchange",
                    reason,
                    "OIDC token exchange failed"
                );
                OidcError::ProviderUnavailable
            })?;
        let mut identity = self.verify_identity(&token, &pending.nonce)?;
        identity.pairing_uuid = pending.pairing_uuid;
        Ok(identity)
    }

    fn verify_identity(
        &self,
        token: &CoreTokenResponse,
        nonce: &Nonce,
    ) -> Result<VerifiedIdentity, OidcError> {
        let id_token = token
            .id_token()
            .ok_or_else(|| reject_identity("missing_id_token"))?;
        // This verifier is exclusively for an ID token returned by the configured issuer's
        // HTTPS code exchange, never for arbitrary inbound JWTs or access tokens. Issuers
        // such as ZITADEL attach project/sibling audiences. Trust these issuer-assigned
        // labels only with a verified, exact authorized party; they grant no RDC privileges.
        // The SDK still requires our client ID, issuer, signature, expiry and nonce.
        let verifier = self
            .client
            .id_token_verifier()
            .set_other_audience_verifier_fn(|audience| {
                !audience.is_empty()
                    && audience.len() <= 255
                    && !audience.chars().any(char::is_control)
            });
        let claims = id_token
            .claims(&verifier, nonce)
            .map_err(|error| reject_identity(claims_failure_reason(&error)))?;
        // openidconnect 4.x deliberately leaves azp validation to the application.
        if !valid_authorized_party(claims, self.config.client_id()) {
            return Err(reject_identity("invalid_authorized_party"));
        }
        if let Some(expected) = claims.access_token_hash() {
            let hash = AccessTokenHash::from_token(
                token.access_token(),
                id_token
                    .signing_alg()
                    .map_err(|_| reject_identity("invalid_access_token_hash_algorithm"))?,
                id_token
                    .signing_key(&verifier)
                    .map_err(|_| reject_identity("invalid_access_token_hash_key"))?,
            )
            .map_err(|_| reject_identity("invalid_access_token_hash"))?;
            if hash != *expected {
                return Err(reject_identity("access_token_hash_mismatch"));
            }
        }
        let principal = PrincipalRef::new(
            claims.issuer().as_str().to_owned(),
            claims.subject().as_str().to_owned(),
        )
        .map_err(|_| reject_identity("invalid_principal"))?;
        let expires_unix_ms = u64::try_from(claims.expiration().timestamp_millis())
            .map_err(|_| reject_identity("invalid_expiration"))?;
        Ok(VerifiedIdentity {
            principal,
            expires_unix_ms,
            pairing_uuid: None,
        })
    }

    /// Exact configured HTTPS origin for callback and mutation checks.
    #[must_use]
    pub fn origin(&self) -> &str {
        self.config.origin()
    }
}

fn valid_authorized_party(
    claims: &openidconnect::core::CoreIdTokenClaims,
    client_id: &str,
) -> bool {
    // An explicitly named authorized party must match even for a single audience.
    // Multiple audiences require azp, otherwise the token's intended client is ambiguous.
    match claims.authorized_party() {
        Some(party) => party.as_str() == client_id,
        None => claims.audiences().len() == 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coolify_oidc_settings_are_optional_together_and_use_managed_origin()
    -> Result<(), Box<dyn std::error::Error>> {
        let issuer = Some("https://issuer.example".to_owned());
        let client = Some("public-oidc-client".to_owned());
        let origin = Some("https://rdc.example".to_owned());
        assert!(OidcConfig::from_public_settings(None, None, None)?.is_none());
        assert!(
            OidcConfig::from_public_settings(Some(String::new()), Some(String::new()), None)?
                .is_none()
        );
        let configured =
            OidcConfig::from_public_settings(issuer.clone(), client.clone(), origin.clone())?
                .ok_or("complete provider settings should yield a configured client")?;
        assert_eq!(configured.issuer(), "https://issuer.example");
        assert_eq!(configured.client_id(), "public-oidc-client");
        assert_eq!(configured.origin(), "https://rdc.example");
        assert!(OidcConfig::from_public_settings(issuer.clone(), None, origin.clone()).is_err());
        assert!(OidcConfig::from_public_settings(None, client.clone(), origin.clone()).is_err());
        assert!(OidcConfig::from_public_settings(issuer.clone(), client.clone(), None).is_err());
        assert!(
            OidcConfig::from_public_settings(
                issuer,
                client,
                Some("http://untrusted.example".into())
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn login_requests_only_required_openid_scope() -> Result<(), Box<dyn std::error::Error>> {
        let config = OidcConfig::new(
            "https://issuer.example".into(),
            "public-oidc-client".into(),
            "https://rdc.example".into(),
        )?;
        let metadata: CoreProviderMetadata = serde_json::from_value(serde_json::json!({
            "issuer": "https://issuer.example",
            "authorization_endpoint": "https://issuer.example/authorize",
            "token_endpoint": "https://issuer.example/token",
            "jwks_uri": "https://issuer.example/jwks",
            "response_types_supported": ["code"],
            "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": ["RS256"]
        }))?;
        let flow = OidcFlow::from_metadata(config, reqwest::Client::new(), metadata)
            .map_err(|_| "test metadata rejected")?;
        let started = flow.start().map_err(|_| "login request rejected")?;
        let url = openidconnect::url::Url::parse(&started.authorization_url)?;
        let query: BTreeMap<_, _> = url.query_pairs().collect();
        assert_eq!(query.get("scope").map(AsRef::as_ref), Some("openid"));
        assert_eq!(
            query.get("prompt").map(AsRef::as_ref),
            Some("select_account")
        );
        assert_eq!(
            query.get("client_id").map(AsRef::as_ref),
            Some("public-oidc-client")
        );
        assert_eq!(
            query.get("redirect_uri").map(AsRef::as_ref),
            Some("https://rdc.example/auth/callback")
        );
        assert_eq!(query.get("response_type").map(AsRef::as_ref), Some("code"));
        assert_eq!(
            query.get("code_challenge_method").map(AsRef::as_ref),
            Some("S256")
        );
        for key in ["state", "nonce", "code_challenge"] {
            assert!(query.get(key).is_some_and(|value| !value.is_empty()));
        }
        assert!(!query.contains_key("client_secret"));
        Ok(())
    }

    #[test]
    fn partial_oidc_settings_report_the_canonical_client_key() {
        assert_eq!(
            OidcConfig::from_public_settings(Some("https://issuer.example".into()), None, None)
                .err(),
            Some("OIDC_ISSUER_URL and OIDC_CLIENT_ID must be configured together")
        );
    }

    #[test]
    fn only_an_exact_https_origin_is_accepted() {
        assert!(
            OidcConfig::new(
                "https://id.example".into(),
                "rdc".into(),
                "https://rdc.example".into()
            )
            .is_ok()
        );
        for origin in [
            "http://rdc.example",
            "https://rdc.example/path",
            "https://rdc.example/",
            "https://user@rdc.example",
            "https://rdc.example?next=bad",
        ] {
            assert!(
                OidcConfig::new("https://id.example".into(), "rdc".into(), origin.into()).is_err()
            );
        }
        assert!(
            OidcConfig::new(
                "http://id.example".into(),
                "rdc".into(),
                "https://rdc.example".into()
            )
            .is_err()
        );
    }

    #[test]
    fn login_is_bound_to_one_browser_and_consumed_once() {
        let pending = PendingLogins::new(1);
        let (_, verifier) = PkceCodeChallenge::new_random_sha256();
        assert!(
            pending
                .insert(
                    "state-one".into(),
                    PendingLogin {
                        cookie_hash: Sha256::digest(b"cookie-one").into(),
                        nonce: Nonce::new_random(),
                        verifier,
                        started: Instant::now(),
                        pairing_uuid: None,
                    }
                )
                .is_ok()
        );
        assert!(matches!(
            pending.consume("state-one", "other-cookie"),
            Err(OidcError::Unauthenticated)
        ));
        assert!(matches!(
            pending.consume("state-one", "cookie-one"),
            Err(OidcError::Unauthenticated)
        ));
    }

    #[test]
    fn capacity_is_bounded_and_successful_consumption_replays_fail() {
        let pending = PendingLogins::new(1);
        let (_, verifier) = PkceCodeChallenge::new_random_sha256();
        assert!(
            pending
                .insert(
                    "one".into(),
                    PendingLogin {
                        cookie_hash: Sha256::digest(b"cookie").into(),
                        nonce: Nonce::new_random(),
                        verifier,
                        started: Instant::now(),
                        pairing_uuid: None,
                    }
                )
                .is_ok()
        );
        let (_, verifier) = PkceCodeChallenge::new_random_sha256();
        assert!(matches!(
            pending.insert(
                "two".into(),
                PendingLogin {
                    cookie_hash: Sha256::digest(b"other").into(),
                    nonce: Nonce::new_random(),
                    verifier,
                    started: Instant::now(),
                    pairing_uuid: None,
                }
            ),
            Err(OidcError::CapacityExceeded)
        ));
        assert!(pending.consume("one", "cookie").is_ok());
        assert!(matches!(
            pending.consume("one", "cookie"),
            Err(OidcError::Unauthenticated)
        ));
    }
}

#[cfg(test)]
mod token_tests;

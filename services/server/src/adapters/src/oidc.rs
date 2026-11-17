//! External OIDC Authorization Code + PKCE for the same-origin browser BFF.
//! Provider credentials and authorization codes never enter Vue state.
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

use openidconnect::{
    AccessTokenHash, AuthorizationCode, ClientId, CsrfToken, EndpointMaybeSet, EndpointNotSet,
    EndpointSet, IssuerUrl, Nonce, OAuth2TokenResponse, PkceCodeChallenge, PkceCodeVerifier,
    RedirectUrl, Scope, TokenResponse,
    core::{CoreAuthenticationFlow, CoreClient, CoreProviderMetadata},
    reqwest,
};
use rdc_server_domain::PrincipalRef;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Public OIDC metadata persisted by one explicit operator registration action.
/// No provider management token or browser credential is stored in this file.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PublicIdentityFile {
    version: u8,
    issuer: String,
    client_id: String,
    origin: String,
}

/// Public runtime inputs. An omitted configuration disables browser sign-in,
/// whereas partially configured identity fails the server startup.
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

    /// Loads versioned public identity settings from an operator-controlled file.
    ///
    /// # Errors
    /// Invalid, unreadable or unrecognized configurations fail closed.
    pub fn from_file(path: &Path) -> Result<Self, &'static str> {
        let metadata =
            std::fs::symlink_metadata(path).map_err(|_| "OIDC configuration file is unreadable")?;
        if !metadata.file_type().is_file() {
            return Err("OIDC configuration file must be a regular file");
        }
        if metadata.len() > 4_096 {
            return Err("OIDC configuration file is too large");
        }
        let bytes = std::fs::read(path).map_err(|_| "OIDC configuration file is unreadable")?;
        if bytes.len() > 4_096 {
            return Err("OIDC configuration file is too large");
        }
        let file: PublicIdentityFile =
            serde_json::from_slice(&bytes).map_err(|_| "OIDC configuration file is invalid")?;
        if file.version != 1 {
            return Err("unsupported OIDC configuration version");
        }
        Self::new(file.issuer, file.client_id, file.origin)
    }

    /// Encodes validated public, non-secret identity settings for operator provisioning.
    ///
    /// # Errors
    /// Returns a serialization error if the public metadata cannot be encoded.
    pub fn to_file_bytes(&self) -> Result<Vec<u8>, serde_json::Error> {
        let file = PublicIdentityFile {
            version: 1,
            issuer: self.issuer.clone(),
            client_id: self.client_id.clone(),
            origin: self.origin.clone(),
        };
        serde_json::to_vec_pretty(&file)
    }

    /// Derives the default colocated identity path from the existing `SQLite` URL.
    #[must_use]
    pub fn path_for_sqlite_database(database_url: &str) -> Option<PathBuf> {
        let path = database_url.strip_prefix("sqlite://")?.split('?').next()?;
        if path.is_empty() || path == ":memory:" {
            return None;
        }
        Some(Path::new(path).parent()?.join("identity.json"))
    }

    /// Resolves the public settings file without introducing a new operator secret.
    ///
    /// # Errors
    /// Invalid explicit file configuration must not be silently ignored.
    pub fn configured_path() -> Result<(Option<PathBuf>, bool), &'static str> {
        match std::env::var("RDC_IDENTITY_CONFIG_FILE") {
            Ok(value) if value.is_empty() => Err("RDC_IDENTITY_CONFIG_FILE must not be empty"),
            Ok(value) => Ok((Some(PathBuf::from(value)), true)),
            Err(std::env::VarError::NotUnicode(_)) => Err("invalid identity configuration path"),
            Err(std::env::VarError::NotPresent) => {
                let url = std::env::var("RDC_DATABASE_URL")
                    .unwrap_or_else(|_| "sqlite://rdc-data/registry.db?mode=rwc".into());
                Ok((Self::path_for_sqlite_database(&url), false))
            }
        }
    }

    /// Reads only non-secret identity metadata, never provider admin credentials.
    ///
    /// # Errors
    /// Partial configuration is forbidden.
    pub fn from_environment() -> Result<Option<Self>, &'static str> {
        fn optional_setting(name: &str) -> Result<Option<String>, &'static str> {
            match std::env::var(name) {
                Ok(value) => Ok(Some(value)),
                Err(std::env::VarError::NotPresent) => Ok(None),
                Err(std::env::VarError::NotUnicode(_)) => Err("OIDC configuration must be UTF-8"),
            }
        }
        let issuer = optional_setting("OIDC_ISSUER_URL")?;
        let client_id = optional_setting("OIDC_CLIENT_ID")?;
        let origin = optional_setting("RDC_PUBLIC_ORIGIN")?;
        if issuer.is_none() && client_id.is_none() && origin.is_none() {
            let (path, explicit) = Self::configured_path()?;
            return match path {
                Some(path) => match std::fs::symlink_metadata(&path) {
                    Ok(_) => Self::from_file(&path).map(Some),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound && !explicit => {
                        Ok(None)
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        Err("configured OIDC identity file is missing")
                    }
                    Err(_) => Err("OIDC identity file cannot be inspected"),
                },
                None => Ok(None),
            };
        }
        Self::new(
            issuer.ok_or("OIDC_ISSUER_URL is required")?,
            client_id.ok_or("OIDC_CLIENT_ID is required")?,
            origin.ok_or("RDC_PUBLIC_ORIGIN is required")?,
        )
        .map(Some)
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

/// The verified subject returned by the provider after a one-time callback.
pub struct VerifiedIdentity {
    /// Stable (issuer, subject), never email or display name as a grant key.
    pub principal: PrincipalRef,
    /// ID token expiration; it limits the locally issued BFF session.
    pub expires_unix_ms: u64,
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
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (url, state, nonce) = self
            .client
            .authorize_url(
                CoreAuthenticationFlow::AuthorizationCode,
                CsrfToken::new_random,
                Nonce::new_random,
            )
            .add_scope(Scope::new("openid".to_owned()))
            .add_scope(Scope::new("profile".to_owned()))
            .set_pkce_challenge(challenge)
            .url();
        let login_cookie = CsrfToken::new_random().secret().clone();
        let pending = PendingLogin {
            cookie_hash: Sha256::digest(login_cookie.as_bytes()).into(),
            nonce,
            verifier,
            started: Instant::now(),
        };
        self.pending.insert(state.secret().clone(), pending)?;
        Ok(StartedLogin {
            authorization_url: url.to_string(),
            login_cookie,
        })
    }

    /// Consumes state before contacting the token endpoint and verifies the
    /// signature, issuer, audience, expiration, nonce and optional access hash.
    ///
    /// # Errors
    /// Rejects replay/mismatched browser state or any unverifiable ID token.
    pub async fn finish(
        &self,
        state: &str,
        code: &str,
        login_cookie: &str,
    ) -> Result<VerifiedIdentity, OidcError> {
        let pending = self.pending.consume(state, login_cookie)?;
        if code.is_empty() || code.len() > 8_192 {
            return Err(OidcError::Unauthenticated);
        }
        let token = self
            .client
            .exchange_code(AuthorizationCode::new(code.to_owned()))
            .set_pkce_verifier(pending.verifier)
            .request_async(&self.http)
            .await
            .map_err(|_| OidcError::ProviderUnavailable)?;
        let id_token = token.id_token().ok_or(OidcError::Unauthenticated)?;
        let verifier = self.client.id_token_verifier();
        let claims = id_token
            .claims(&verifier, &pending.nonce)
            .map_err(|_| OidcError::Unauthenticated)?;
        if let Some(expected) = claims.access_token_hash() {
            let hash = AccessTokenHash::from_token(
                token.access_token(),
                id_token
                    .signing_alg()
                    .map_err(|_| OidcError::Unauthenticated)?,
                id_token
                    .signing_key(&verifier)
                    .map_err(|_| OidcError::Unauthenticated)?,
            )
            .map_err(|_| OidcError::Unauthenticated)?;
            if hash != *expected {
                return Err(OidcError::Unauthenticated);
            }
        }
        let principal = PrincipalRef::new(
            claims.issuer().as_str().to_owned(),
            claims.subject().as_str().to_owned(),
        )
        .map_err(|_| OidcError::Unauthenticated)?;
        let expires_unix_ms = u64::try_from(claims.expiration().timestamp_millis())
            .map_err(|_| OidcError::Unauthenticated)?;
        Ok(VerifiedIdentity {
            principal,
            expires_unix_ms,
        })
    }

    /// Exact configured HTTPS origin for callback and mutation checks.
    #[must_use]
    pub fn origin(&self) -> &str {
        self.config.origin()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_identity_file_is_versioned_and_rejects_unexpected_fields()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("identity.json");
        let valid = OidcConfig::new(
            "https://auth.example".into(),
            "issued-client".into(),
            "https://rdc.example".into(),
        )?;
        std::fs::write(&path, valid.to_file_bytes()?)?;
        let restored = OidcConfig::from_file(&path)?;
        assert_eq!(restored.issuer(), "https://auth.example");
        assert_eq!(restored.client_id(), "issued-client");
        assert_eq!(restored.origin(), "https://rdc.example");
        std::fs::write(&path, br#"{"version":2,"issuer":"https://auth.example","client_id":"issued-client","origin":"https://rdc.example"}"#)?;
        assert!(OidcConfig::from_file(&path).is_err());
        std::fs::write(&path, br#"{"version":1,"issuer":"https://auth.example","client_id":"issued-client","origin":"https://rdc.example","admin_token":"leak"}"#)?;
        assert!(OidcConfig::from_file(&path).is_err());
        Ok(())
    }

    #[test]
    fn identity_file_defaults_beside_existing_sqlite_file() {
        assert_eq!(
            OidcConfig::path_for_sqlite_database("sqlite:///var/lib/rdc/registry.db?mode=rwc"),
            Some(PathBuf::from("/var/lib/rdc/identity.json")),
        );
        assert_eq!(
            OidcConfig::path_for_sqlite_database("sqlite://rdc-data/registry.db?mode=rwc"),
            Some(PathBuf::from("rdc-data/identity.json")),
        );
        assert!(OidcConfig::path_for_sqlite_database("postgresql://server/database").is_none());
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

//! RFC 7662 resource-client verification. The issuer, not RDC, interprets
//! the opaque access token. The resource credential never becomes a caller.
use super::{
    McpOAuth, VerifyError, audience_contains, read_provider_response, valid_authorized_client,
    valid_identifier,
};
use openidconnect::{
    ClientSecret,
    url::{Url, form_urlencoded},
};
use rdc_server_domain::PrincipalRef;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;

const ENDPOINT_TTL: Duration = Duration::from_mins(5);
const RESULT_TTL: Duration = Duration::from_secs(30);
const CACHE_CAPACITY: usize = 256;

#[derive(Deserialize)]
struct IntrospectionMetadata {
    issuer: String,
    introspection_endpoint: String,
}

struct CachedEndpoint {
    fetched: Instant,
    url: Url,
}

struct VerifiedAccess {
    principal: PrincipalRef,
    expires_at: u64,
}

struct CachedPrincipal {
    access: VerifiedAccess,
    valid_until: Instant,
}

impl CachedPrincipal {
    fn current(&self, now: u64) -> bool {
        self.valid_until > Instant::now() && self.access.expires_at > now
    }
}

#[derive(Default)]
struct PrincipalCache {
    entries: HashMap<[u8; 32], CachedPrincipal>,
}

impl PrincipalCache {
    fn lookup(&mut self, key: &[u8; 32], now: u64) -> Option<PrincipalRef> {
        if let Some(entry) = self.entries.get(key).filter(|entry| entry.current(now)) {
            return Some(entry.access.principal.clone());
        }
        self.entries.remove(key);
        None
    }

    fn insert(&mut self, key: [u8; 32], access: VerifiedAccess, now: u64) {
        self.entries.retain(|_, entry| entry.current(now));
        if self.entries.len() >= CACHE_CAPACITY
            && !self.entries.contains_key(&key)
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.valid_until)
                .map(|(key, _)| *key)
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(
            key,
            CachedPrincipal {
                access,
                valid_until: Instant::now() + RESULT_TTL,
            },
        );
    }
}

pub(super) struct IntrospectionVerifier {
    client_id: String,
    client_secret: ClientSecret,
    endpoint: Mutex<Option<CachedEndpoint>>,
    cache: Mutex<PrincipalCache>,
}

fn encode_credential(value: &str) -> String {
    form_urlencoded::byte_serialize(value.as_bytes())
        .collect::<String>()
        .replace("%20", "+")
}

fn unix_now() -> Result<u64, VerifyError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .map_err(|_| VerifyError::Unavailable)
}

fn validated_endpoint(metadata: &IntrospectionMetadata, issuer: &str) -> Result<Url, VerifyError> {
    if metadata.issuer != issuer {
        return Err(VerifyError::Unavailable);
    }
    let issuer_url = Url::parse(issuer).map_err(|_| VerifyError::Unavailable)?;
    let url = Url::parse(&metadata.introspection_endpoint).map_err(|_| VerifyError::Unavailable)?;
    // Credentials are scoped to this issuer. ZITADEL publishes introspection
    // on the same origin; cross-origin credential forwarding is not permitted.
    if url.scheme() != "https"
        || url.origin() != issuer_url.origin()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(VerifyError::Unavailable);
    }
    Ok(url)
}

fn access_expiry(claims: &Value, now: u64) -> Result<u64, VerifyError> {
    let claim_time = |name| {
        claims
            .get(name)
            .and_then(Value::as_u64)
            .ok_or(VerifyError::InvalidClaims)
    };
    let exp = claim_time("exp")?;
    if exp <= now {
        return Err(VerifyError::Expired);
    }
    if claim_time("iat")? > now || claim_time("nbf")? > now {
        return Err(VerifyError::NotYetValid);
    }
    Ok(exp)
}

fn verified_access(
    claims: &Value,
    issuer: &str,
    audience: &str,
    now: u64,
) -> Result<VerifiedAccess, VerifyError> {
    match claims.get("active").and_then(Value::as_bool) {
        Some(true) => {}
        Some(false) => return Err(VerifyError::Inactive),
        None => return Err(VerifyError::IntrospectionFailed),
    }
    if claims.get("iss").and_then(Value::as_str) != Some(issuer) {
        return Err(VerifyError::InvalidIssuer);
    }
    if !audience_contains(claims, audience) {
        return Err(VerifyError::InvalidAudience);
    }
    if !claims
        .get("token_type")
        .and_then(Value::as_str)
        .is_some_and(|value| value.eq_ignore_ascii_case("bearer"))
        || claims
            .get("jti")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        || !claims
            .get("client_id")
            .and_then(Value::as_str)
            .is_some_and(valid_identifier)
        || !valid_authorized_client(claims)
        || ["act", "nonce", "at_hash", "c_hash"]
            .iter()
            .any(|name| claims.get(name).is_some())
    {
        return Err(VerifyError::InvalidClaims);
    }
    // Unlike the JWT payload, a legitimate ZITADEL introspection response
    // includes auth_time and amr. The authenticated endpoint establishes type.
    let expires_at = access_expiry(claims, now)?;
    let subject = claims
        .get("sub")
        .and_then(Value::as_str)
        .ok_or(VerifyError::InvalidClaims)?;
    let principal = PrincipalRef::new(issuer.to_owned(), subject.to_owned())
        .map_err(|_| VerifyError::InvalidClaims)?;
    Ok(VerifiedAccess {
        principal,
        expires_at,
    })
}

impl IntrospectionVerifier {
    pub(super) fn new(client_id: &str, client_secret: &str) -> Result<Self, &'static str> {
        if !valid_identifier(client_id)
            || client_secret.is_empty()
            || client_secret.len() > 8192
            || client_secret.chars().any(char::is_control)
        {
            return Err("invalid MCP resource client credentials");
        }
        Ok(Self {
            client_id: encode_credential(client_id),
            client_secret: ClientSecret::new(encode_credential(client_secret)),
            endpoint: Mutex::new(None),
            cache: Mutex::new(PrincipalCache::default()),
        })
    }

    async fn endpoint(&self, auth: &McpOAuth) -> Result<Url, VerifyError> {
        let mut cached = self.endpoint.lock().await;
        if let Some(entry) = cached
            .as_ref()
            .filter(|entry| entry.fetched.elapsed() < ENDPOINT_TTL)
        {
            return Ok(entry.url.clone());
        }
        let metadata: IntrospectionMetadata = auth
            .read_provider(&format!(
                "{}/.well-known/openid-configuration",
                auth.issuer.trim_end_matches('/')
            ))
            .await?;
        let url = validated_endpoint(&metadata, &auth.issuer)?;
        *cached = Some(CachedEndpoint {
            fetched: Instant::now(),
            url: url.clone(),
        });
        Ok(url)
    }

    pub(super) async fn verify(
        &self,
        auth: &McpOAuth,
        token: &str,
    ) -> Result<PrincipalRef, VerifyError> {
        let digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        if let Some(principal) = self.cache.lock().await.lookup(&digest, unix_now()?) {
            return Ok(principal);
        }
        let endpoint = self.endpoint(auth).await?;
        let response = auth
            .http
            .post(endpoint)
            .basic_auth(&self.client_id, Some(self.client_secret.secret()))
            .form(&[("token", token), ("token_type_hint", "access_token")])
            .send()
            .await
            .map_err(|_| VerifyError::Unavailable)?;
        let claims: Value =
            read_provider_response(response, VerifyError::IntrospectionFailed).await?;
        let now = unix_now()?;
        let access = verified_access(&claims, &auth.issuer, &auth.audience, now)?;
        let principal = access.principal.clone();
        self.cache.lock().await.insert(digest, access, now);
        Ok(principal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_never_follow_untrusted_metadata() {
        let issuer = "https://issuer.example";
        for endpoint in [
            "https://other.example/introspect",
            "http://issuer.example/introspect",
            "https://user:pass@issuer.example/introspect",
            "https://issuer.example/introspect?query=1",
            "https://issuer.example/introspect#fragment",
        ] {
            let metadata = IntrospectionMetadata {
                issuer: issuer.into(),
                introspection_endpoint: endpoint.into(),
            };
            assert!(validated_endpoint(&metadata, issuer).is_err(), "{endpoint}");
        }
        let mut metadata = IntrospectionMetadata {
            issuer: issuer.into(),
            introspection_endpoint: format!("{issuer}/introspect"),
        };
        assert!(validated_endpoint(&metadata, issuer).is_ok());
        metadata.issuer = "https://other.example".into();
        assert!(validated_endpoint(&metadata, issuer).is_err());
    }

    #[test]
    fn positive_cache_is_bounded_and_never_extends_access_lifetime()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cache = PrincipalCache::default();
        for n in 0..=CACHE_CAPACITY {
            let key: [u8; 32] = Sha256::digest(n.to_le_bytes()).into();
            let access = VerifiedAccess {
                principal: PrincipalRef::new(
                    "https://issuer.example".into(),
                    "fixture-user".into(),
                )?,
                expires_at: 110,
            };
            cache.insert(key, access, 100);
        }
        assert_eq!(cache.entries.len(), CACHE_CAPACITY);
        let last: [u8; 32] = Sha256::digest(CACHE_CAPACITY.to_le_bytes()).into();
        assert!(cache.lookup(&last, 109).is_some());
        assert!(cache.lookup(&last, 110).is_none());
        let next: [u8; 32] = Sha256::digest(b"synthetic-token").into();
        let access = VerifiedAccess {
            principal: PrincipalRef::new("https://issuer.example".into(), "fixture-user".into())?,
            expires_at: 1000,
        };
        cache.insert(next, access, 100);
        cache
            .entries
            .get_mut(&next)
            .ok_or("missing cache entry")?
            .valid_until = Instant::now();
        assert!(cache.lookup(&next, 100).is_none());
        Ok(())
    }
}

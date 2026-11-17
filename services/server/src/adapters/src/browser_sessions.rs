//! Bounded opaque browser sessions; provider tokens never enter browser state.
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rdc_server_application::routing::Clock;
use rdc_server_domain::PrincipalRef;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use subtle::ConstantTimeEq;

/// Authentication and CSRF failures deliberately reveal no session metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionError {
    /// Missing, malformed or expired authentication.
    Unauthenticated,
    /// Wrong origin or session-bound CSRF value.
    AccessDenied,
    /// The bounded store or secure random source is unavailable.
    Unavailable,
}
/// Verified external identity and current CSRF token, held only in memory by the UI.
pub struct SessionView {
    /// Issuer-scoped verified identity.
    pub principal: PrincipalRef,
    /// Optional bounded display name.
    pub display_name: Option<String>,
    /// Session-bound mutation token, never persisted by the UI.
    pub csrf_token: String,
}
/// One fresh opaque cookie and verified caller view.
pub struct CreatedSession {
    /// Set only as a `Secure`, `HttpOnly`, `SameSite=Lax`, `Path=/` `__Host-` cookie.
    pub cookie_value: String,
    /// Caller details for the current session.
    pub view: SessionView,
}
struct Entry {
    principal: PrincipalRef,
    display_name: Option<String>,
    csrf: [u8; 32],
    created_mono_ms: u64,
    last_seen_mono_ms: u64,
    upstream_expires_unix_ms: u64,
}
/// Bounded server-side sessions; identifiers have 256 bits of secure randomness.
pub struct BrowserSessions {
    clock: Arc<dyn Clock>,
    sessions: Mutex<BTreeMap<[u8; 32], Entry>>,
    capacity: usize,
}
impl BrowserSessions {
    /// Composes a clock and hard session capacity.
    #[must_use]
    pub fn new(clock: Arc<dyn Clock>, capacity: usize) -> Self {
        Self {
            clock,
            sessions: Mutex::new(BTreeMap::new()),
            capacity,
        }
    }
    /// Creates a fresh session after the OIDC adapter verified every claim.
    ///
    /// # Errors
    /// Rejects expired upstream identity, invalid name or exhausted storage.
    pub fn create(
        &self,
        principal: PrincipalRef,
        display_name: Option<String>,
        upstream_expires_unix_ms: u64,
    ) -> Result<CreatedSession, SessionError> {
        let now_unix = self.clock.unix_ms();
        let now_mono = self.clock.monotonic_ms();
        if now_unix >= upstream_expires_unix_ms {
            return Err(SessionError::Unauthenticated);
        }
        if display_name
            .as_ref()
            .is_some_and(|name| name.len() > 256 || name.chars().any(char::is_control))
        {
            return Err(SessionError::Unavailable);
        }
        let cookie = random_secret()?;
        let csrf = random_secret()?;
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| SessionError::Unavailable)?;
        sessions.retain(|_, entry| valid(entry, now_unix, now_mono));
        if sessions.len() >= self.capacity {
            return Err(SessionError::Unavailable);
        }
        let view = SessionView {
            principal: principal.clone(),
            display_name: display_name.clone(),
            csrf_token: URL_SAFE_NO_PAD.encode(csrf),
        };
        sessions.insert(
            digest(cookie),
            Entry {
                principal,
                display_name,
                csrf,
                created_mono_ms: now_mono,
                last_seen_mono_ms: now_mono,
                upstream_expires_unix_ms,
            },
        );
        Ok(CreatedSession {
            cookie_value: URL_SAFE_NO_PAD.encode(cookie),
            view,
        })
    }
    /// Authenticates and refreshes only an already-valid session.
    ///
    /// # Errors
    /// Returns unauthenticated without revealing why a cookie is invalid.
    pub fn authenticate(&self, cookie: &str) -> Result<SessionView, SessionError> {
        let key = digest(decode_secret(cookie)?);
        let now_unix = self.clock.unix_ms();
        let now_mono = self.clock.monotonic_ms();
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| SessionError::Unavailable)?;
        let entry = sessions
            .get_mut(&key)
            .ok_or(SessionError::Unauthenticated)?;
        if !valid(entry, now_unix, now_mono) {
            sessions.remove(&key);
            return Err(SessionError::Unauthenticated);
        }
        entry.last_seen_mono_ms = now_mono;
        Ok(SessionView {
            principal: entry.principal.clone(),
            display_name: entry.display_name.clone(),
            csrf_token: URL_SAFE_NO_PAD.encode(entry.csrf),
        })
    }
    /// Validates CSRF and exact configured Origin before invalidating the session.
    ///
    /// # Errors
    /// Rejects absent/expired authentication and missing/foreign protection.
    pub fn logout(
        &self,
        cookie: &str,
        csrf: &str,
        origin: &str,
        expected_origin: &str,
    ) -> Result<(), SessionError> {
        let key = digest(decode_secret(cookie)?);
        let submitted = decode_secret(csrf).map_err(|_| SessionError::AccessDenied)?;
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| SessionError::Unavailable)?;
        let entry = sessions.get(&key).ok_or(SessionError::Unauthenticated)?;
        if !valid(entry, self.clock.unix_ms(), self.clock.monotonic_ms()) {
            return Err(SessionError::Unauthenticated);
        }
        if origin != expected_origin || !bool::from(entry.csrf.ct_eq(&submitted)) {
            return Err(SessionError::AccessDenied);
        }
        sessions.remove(&key);
        Ok(())
    }
}
fn valid(entry: &Entry, now_unix: u64, now_mono: u64) -> bool {
    now_unix < entry.upstream_expires_unix_ms
        && now_mono
            .checked_sub(entry.created_mono_ms)
            .is_some_and(|elapsed| elapsed < 28_800_000)
        && now_mono
            .checked_sub(entry.last_seen_mono_ms)
            .is_some_and(|idle| idle < 1_800_000)
}
fn random_secret() -> Result<[u8; 32], SessionError> {
    let mut value = [0; 32];
    rustls::crypto::ring::default_provider()
        .secure_random
        .fill(&mut value)
        .map_err(|_| SessionError::Unavailable)?;
    Ok(value)
}
fn digest(value: [u8; 32]) -> [u8; 32] {
    Sha256::digest(value).into()
}
fn decode_secret(value: &str) -> Result<[u8; 32], SessionError> {
    if value.len() != 43 {
        return Err(SessionError::Unauthenticated);
    }
    URL_SAFE_NO_PAD
        .decode(value)
        .map_err(|_| SessionError::Unauthenticated)?
        .try_into()
        .map_err(|_| SessionError::Unauthenticated)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    struct Time {
        wall: AtomicU64,
        mono: AtomicU64,
    }
    impl Clock for Time {
        fn unix_ms(&self) -> u64 {
            self.wall.load(Ordering::SeqCst)
        }
        fn monotonic_ms(&self) -> u64 {
            self.mono.load(Ordering::SeqCst)
        }
    }
    fn principal() -> Result<PrincipalRef, rdc_server_domain::DomainError> {
        PrincipalRef::new("issuer".into(), "alice".into())
    }
    #[test]
    fn idle_expiry_uses_monotonic_time_even_when_wall_clock_rolls_back()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = Arc::new(Time {
            wall: AtomicU64::new(1000),
            mono: AtomicU64::new(1000),
        });
        let sessions = BrowserSessions::new(clock.clone(), 2);
        let created = sessions
            .create(principal()?, None, u64::MAX)
            .map_err(|e| format!("{e:?}"))?;
        clock.wall.store(0, Ordering::SeqCst);
        clock.mono.store(1_801_001, Ordering::SeqCst);
        assert!(matches!(
            sessions.authenticate(&created.cookie_value),
            Err(SessionError::Unauthenticated)
        ));
        Ok(())
    }

    #[test]
    fn inactivity_window_slides_only_after_successful_authentication()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = Arc::new(Time {
            wall: AtomicU64::new(1_000),
            mono: AtomicU64::new(1_000),
        });
        let sessions = BrowserSessions::new(clock.clone(), 1);
        let created = sessions
            .create(principal()?, None, u64::MAX)
            .map_err(|error| format!("{error:?}"))?;

        clock.mono.store(1_700_000, Ordering::SeqCst);
        assert!(sessions.authenticate(&created.cookie_value).is_ok());

        clock.mono.store(3_300_000, Ordering::SeqCst);
        assert!(sessions.authenticate(&created.cookie_value).is_ok());

        clock.mono.store(5_100_001, Ordering::SeqCst);
        assert!(matches!(
            sessions.authenticate(&created.cookie_value),
            Err(SessionError::Unauthenticated)
        ));
        Ok(())
    }

    #[test]
    fn absolute_session_lifetime_cannot_be_extended_by_activity()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = Arc::new(Time {
            wall: AtomicU64::new(1_000),
            mono: AtomicU64::new(1_000),
        });
        let sessions = BrowserSessions::new(clock.clone(), 1);
        let created = sessions
            .create(principal()?, None, u64::MAX)
            .map_err(|error| format!("{error:?}"))?;

        for step in 1..=16 {
            clock.mono.store(1_000 + step * 1_740_000, Ordering::SeqCst);
            assert!(sessions.authenticate(&created.cookie_value).is_ok());
        }

        clock.mono.store(28_801_000, Ordering::SeqCst);
        assert!(matches!(
            sessions.authenticate(&created.cookie_value),
            Err(SessionError::Unauthenticated)
        ));
        Ok(())
    }
    #[test]
    fn csrf_origin_logout_and_bounded_storage_are_enforced()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = Arc::new(Time {
            wall: AtomicU64::new(1000),
            mono: AtomicU64::new(1000),
        });
        let sessions = BrowserSessions::new(clock, 1);
        let created = sessions
            .create(principal()?, Some("Alice".into()), u64::MAX)
            .map_err(|e| format!("{e:?}"))?;
        assert!(matches!(
            sessions.create(principal()?, None, u64::MAX),
            Err(SessionError::Unavailable)
        ));
        assert!(matches!(
            sessions.logout(
                &created.cookie_value,
                &created.view.csrf_token,
                "https://evil.invalid",
                "https://rdc.invalid"
            ),
            Err(SessionError::AccessDenied)
        ));
        assert!(matches!(
            sessions.logout(
                &created.cookie_value,
                &URL_SAFE_NO_PAD.encode([0; 32]),
                "https://rdc.invalid",
                "https://rdc.invalid"
            ),
            Err(SessionError::AccessDenied)
        ));
        sessions
            .logout(
                &created.cookie_value,
                &created.view.csrf_token,
                "https://rdc.invalid",
                "https://rdc.invalid",
            )
            .map_err(|e| format!("{e:?}"))?;
        assert!(matches!(
            sessions.authenticate(&created.cookie_value),
            Err(SessionError::Unauthenticated)
        ));
        Ok(())
    }
}

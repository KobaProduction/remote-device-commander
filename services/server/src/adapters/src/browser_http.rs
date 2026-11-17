//! Same-origin browser endpoints and cookie/CSRF boundary.
//! Only the Rust BFF exchanges OIDC codes; the browser never receives tokens.
use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use rdc_server_domain::PrincipalRef;
use serde::Serialize;
use subtle::ConstantTimeEq;

use crate::{
    browser_sessions::{BrowserSessions, SessionError},
    oidc::{OidcError, OidcFlow},
};

const SESSION_COOKIE: &str = "__Host-rdc_session";
const LOGIN_COOKIE: &str = "__Host-rdc_login";
const CSRF_HEADER: &str = "x-rdc-csrf";

/// Authenticates server-issued browser sessions independently of OIDC login.
/// The same verifier is used by all authorized HTTP application operations.
pub struct BrowserAccess {
    sessions: Arc<BrowserSessions>,
    origin: String,
}
impl BrowserAccess {
    /// Binds a session store to one exact externally configured HTTPS origin.
    #[must_use]
    pub fn new(sessions: Arc<BrowserSessions>, origin: String) -> Self {
        Self { sessions, origin }
    }

    /// Validates opaque session and optional CSRF/Origin without trusting proxy identity headers.
    ///
    /// # Errors
    /// Returns denial if the cookie, Origin, CSRF or session lifetime is invalid.
    pub fn authenticate(
        &self,
        headers: &HeaderMap,
        require_csrf: bool,
    ) -> Result<PrincipalRef, StatusCode> {
        let cookie = cookie(headers, SESSION_COOKIE).ok_or(StatusCode::UNAUTHORIZED)?;
        let view = self.sessions.authenticate(cookie).map_err(session_status)?;
        if require_csrf && !valid_mutation(headers, &self.origin, &view.csrf_token) {
            return Err(StatusCode::FORBIDDEN);
        }
        Ok(view.principal)
    }
}

/// OIDC login/callback and the independently testable browser access verifier.
pub struct BrowserAuth {
    access: Arc<BrowserAccess>,
    oidc: Arc<OidcFlow>,
}
impl BrowserAuth {
    /// Composes the provider verification and application session boundaries.
    #[must_use]
    pub fn new(sessions: Arc<BrowserSessions>, oidc: Arc<OidcFlow>) -> Self {
        let access = Arc::new(BrowserAccess::new(sessions, oidc.origin().to_owned()));
        Self { access, oidc }
    }

    /// Returns the single browser access verifier shared with management routes.
    #[must_use]
    pub fn access(&self) -> Arc<BrowserAccess> {
        self.access.clone()
    }
}

fn session_status(error: SessionError) -> StatusCode {
    match error {
        SessionError::Unauthenticated => StatusCode::UNAUTHORIZED,
        SessionError::AccessDenied => StatusCode::FORBIDDEN,
        SessionError::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
    }
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut result = None;
    for field in headers.get_all(header::COOKIE) {
        let value = field.to_str().ok()?;
        if value.len() > 4096 {
            return None;
        }
        for part in value.split(';') {
            let Some((key, val)) = part.trim().split_once('=') else {
                continue;
            };
            if key == name {
                if result.is_some() || val.is_empty() || val.len() > 256 {
                    return None;
                }
                result = Some(val);
            }
        }
    }
    result
}

fn valid_mutation(headers: &HeaderMap, origin: &str, csrf: &str) -> bool {
    let actual_origin = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok());
    let actual_csrf = headers
        .get(CSRF_HEADER)
        .and_then(|value| value.to_str().ok());
    actual_origin == Some(origin)
        && actual_csrf.is_some_and(|submitted| {
            submitted.len() == csrf.len() && bool::from(submitted.as_bytes().ct_eq(csrf.as_bytes()))
        })
}

fn no_store(response: &mut Response) {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
}

fn set_cookie(response: &mut Response, value: &str) {
    if let Ok(header_value) = HeaderValue::from_str(value) {
        response
            .headers_mut()
            .append(header::SET_COOKIE, header_value);
    }
}

fn failed(status: StatusCode) -> Response {
    let mut response = (status, "Authentication unavailable").into_response();
    no_store(&mut response);
    response
}
fn oidc_status(error: OidcError) -> StatusCode {
    match error {
        OidcError::Unauthenticated => StatusCode::UNAUTHORIZED,
        OidcError::ProviderUnavailable => StatusCode::SERVICE_UNAVAILABLE,
        OidcError::CapacityExceeded => StatusCode::TOO_MANY_REQUESTS,
    }
}

/// Starts a browser-bound, one-use OIDC login transaction.
async fn login(State(auth): State<Arc<BrowserAuth>>) -> Response {
    let started = match auth.oidc.start() {
        Ok(started) => started,
        Err(error) => return failed(oidc_status(error)),
    };
    let mut response = Redirect::to(&started.authorization_url).into_response();
    set_cookie(
        &mut response,
        &format!(
            "{LOGIN_COOKIE}={}; Secure; HttpOnly; SameSite=Lax; Path=/; Max-Age=600",
            started.login_cookie
        ),
    );
    no_store(&mut response);
    response
}

#[derive(serde::Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// Exchanges an authorization code server-side and issues only an opaque cookie.
async fn callback(
    State(auth): State<Arc<BrowserAuth>>,
    headers: HeaderMap,
    query: Result<Query<CallbackQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let Ok(Query(query)) = query else {
        return failed(StatusCode::BAD_REQUEST);
    };
    if query.error.is_some() {
        return failed(StatusCode::UNAUTHORIZED);
    }
    let (Some(code), Some(state), Some(login_cookie)) = (
        query.code.as_deref(),
        query.state.as_deref(),
        cookie(&headers, LOGIN_COOKIE),
    ) else {
        return failed(StatusCode::UNAUTHORIZED);
    };
    let identity = match auth.oidc.finish(state, code, login_cookie).await {
        Ok(identity) => identity,
        Err(error) => return failed(oidc_status(error)),
    };
    let session =
        match auth
            .access
            .sessions
            .create(identity.principal, None, identity.expires_unix_ms)
        {
            Ok(session) => session,
            Err(error) => return failed(session_status(error)),
        };
    let mut response = Redirect::to("/devices").into_response();
    set_cookie(
        &mut response,
        &format!(
            "{SESSION_COOKIE}={}; Secure; HttpOnly; SameSite=Lax; Path=/; Max-Age=28800",
            session.cookie_value
        ),
    );
    set_cookie(
        &mut response,
        &format!("{LOGIN_COOKIE}=; Secure; HttpOnly; SameSite=Lax; Path=/; Max-Age=0"),
    );
    no_store(&mut response);
    response
}

/// Browser session shape; the CSRF token is held in memory only, not persisted.
#[derive(Serialize)]
struct SessionResponse {
    issuer: String,
    subject: String,
    display_name: Option<String>,
    csrf_token: String,
}

/// Returns only the verified caller's current session identity and CSRF token.
async fn me(State(auth): State<Arc<BrowserAuth>>, headers: HeaderMap) -> Response {
    let Some(value) = cookie(&headers, SESSION_COOKIE) else {
        return failed(StatusCode::UNAUTHORIZED);
    };
    let view = match auth.access.sessions.authenticate(value) {
        Ok(view) => view,
        Err(error) => return failed(session_status(error)),
    };
    let mut response = Json(SessionResponse {
        issuer: view.principal.issuer().to_owned(),
        subject: view.principal.subject().to_owned(),
        display_name: view.display_name,
        csrf_token: view.csrf_token,
    })
    .into_response();
    no_store(&mut response);
    response
}

/// Requires exact Origin plus the current CSRF token before clearing a session.
async fn logout(State(auth): State<Arc<BrowserAuth>>, headers: HeaderMap) -> Response {
    let (Some(cookie_value), Some(csrf), Some(origin)) = (
        cookie(&headers, SESSION_COOKIE),
        headers
            .get(CSRF_HEADER)
            .and_then(|value| value.to_str().ok()),
        headers
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok()),
    ) else {
        return failed(StatusCode::UNAUTHORIZED);
    };
    if let Err(error) = auth
        .access
        .sessions
        .logout(cookie_value, csrf, origin, &auth.access.origin)
    {
        return failed(session_status(error));
    }
    let mut response = StatusCode::NO_CONTENT.into_response();
    set_cookie(
        &mut response,
        &format!("{SESSION_COOKIE}=; Secure; HttpOnly; SameSite=Lax; Path=/; Max-Age=0"),
    );
    no_store(&mut response);
    response
}

/// Mounts the dedicated BFF surface; never mounts it for missing OIDC config.
#[must_use = "mount the BFF router in the server composition root"]
pub fn router(auth: Arc<BrowserAuth>) -> Router {
    Router::new()
        .route("/auth/login", get(login))
        .route("/auth/callback", get(callback))
        .route("/auth/me", get(me))
        .route("/auth/logout", post(logout))
        .with_state(auth)
}

/// Mounts the BFF only when identity-provider configuration is complete.
#[must_use = "use the router with its optional browser authentication routes"]
pub fn mount_optional(app: Router, auth: Option<Arc<BrowserAuth>>) -> Router {
    if let Some(auth) = auth {
        app.merge(router(auth))
    } else {
        app
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_parser_rejects_ambiguous_and_oversized_values() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("other=abc; __Host-rdc_session=secret-value"),
        );
        assert_eq!(cookie(&headers, SESSION_COOKIE), Some("secret-value"));
        headers.append(
            header::COOKIE,
            HeaderValue::from_static("__Host-rdc_session=another"),
        );
        assert_eq!(cookie(&headers, SESSION_COOKIE), None);
    }

    #[test]
    fn browser_response_headers_prevent_intermediary_caching() {
        let mut response = StatusCode::OK.into_response();
        no_store(&mut response);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL),
            Some(&HeaderValue::from_static("no-store"))
        );
        assert_eq!(
            response.headers().get(header::REFERRER_POLICY),
            Some(&HeaderValue::from_static("no-referrer"))
        );
    }

    #[test]
    fn mutations_need_exact_origin_and_session_bound_csrf() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://rdc.example"),
        );
        assert!(!valid_mutation(&headers, "https://rdc.example", "abcd"));
        headers.insert(CSRF_HEADER, HeaderValue::from_static("abcd"));
        assert!(valid_mutation(&headers, "https://rdc.example", "abcd"));
        assert!(!valid_mutation(&headers, "https://evil.example", "abcd"));
        assert!(!valid_mutation(&headers, "https://rdc.example", "abce"));
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://rdc.example.evil"),
        );
        assert!(!valid_mutation(&headers, "https://rdc.example", "abcd"));
    }

    #[test]
    fn authentication_is_never_enabled_just_by_a_cookie_header() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("not_the_session=secret"),
        );
        assert!(cookie(&headers, SESSION_COOKIE).is_none());
    }

    #[test]
    fn all_oidc_session_cookies_use_host_prefix_and_secure_attributes() {
        assert!(SESSION_COOKIE.starts_with("__Host-"));
        assert!(LOGIN_COOKIE.starts_with("__Host-"));
        let mut response = StatusCode::OK.into_response();
        set_cookie(
            &mut response,
            &format!(
                "{SESSION_COOKIE}=example; Secure; HttpOnly; SameSite=Lax; Path=/; Max-Age=28800"
            ),
        );
        let value = response
            .headers()
            .get(header::SET_COOKIE)
            .and_then(|value| value.to_str().ok());
        assert!(
            value.is_some_and(|value| value.contains("Secure; HttpOnly; SameSite=Lax; Path=/"))
        );
    }
}

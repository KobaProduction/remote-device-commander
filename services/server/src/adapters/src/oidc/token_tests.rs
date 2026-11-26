//! Signed, isolated OIDC token regressions; no live user credentials or provider keys.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use openidconnect::{
    AccessToken, Audience, EmptyExtraTokenFields, JsonWebKeyId, PrivateSigningKey, StandardClaims,
    SubjectIdentifier,
    core::{
        CoreEdDsaPrivateSigningKey, CoreIdToken, CoreIdTokenClaims, CoreIdTokenFields,
        CoreJsonWebKeySet, CoreJwsSigningAlgorithm, CoreTokenType,
    },
};

const ISSUER: &str = "https://issuer.example";
const CLIENT: &str = "rdc-client";
const NONCE: &str = "fixture-nonce";
const ACCESS: &str = "fixture-access-token";

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn signing_key() -> Result<CoreEdDsaPrivateSigningKey, Box<dyn std::error::Error>> {
    let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
        .map_err(|_| "fixture key generation failed")?;
    let encoded = STANDARD.encode(pkcs8.as_ref());
    let lines = encoded
        .as_bytes()
        .chunks(64)
        .map(std::str::from_utf8)
        .collect::<Result<Vec<_>, _>>()?
        .join("\n");
    let pem = format!("-----BEGIN PRIVATE KEY-----\n{lines}\n-----END PRIVATE KEY-----\n");
    Ok(CoreEdDsaPrivateSigningKey::from_ed25519_pem(
        &pem,
        Some(JsonWebKeyId::new("fixture-key".into())),
    )?)
}

fn metadata(
    issuer: &str,
    key: &CoreEdDsaPrivateSigningKey,
) -> Result<CoreProviderMetadata, serde_json::Error> {
    let metadata: CoreProviderMetadata = serde_json::from_value(serde_json::json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/authorize"),
        "token_endpoint": format!("{issuer}/token"),
        "jwks_uri": format!("{issuer}/jwks"),
        "response_types_supported": ["code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["EdDSA"]
    }))?;
    Ok(metadata.set_jwks(CoreJsonWebKeySet::new(vec![key.as_verification_key()])))
}

fn flow(key: &CoreEdDsaPrivateSigningKey) -> Result<OidcFlow, Box<dyn std::error::Error>> {
    let config = OidcConfig::new(ISSUER.into(), CLIENT.into(), "https://rdc.example".into())?;
    OidcFlow::from_metadata(config, reqwest::Client::new(), metadata(ISSUER, key)?)
        .map_err(|_| "fixture configuration rejected".into())
}

fn claims(
    issuer: &str,
    audiences: &[&str],
    azp: Option<&str>,
    nonce: &str,
) -> Result<CoreIdTokenClaims, Box<dyn std::error::Error>> {
    let now = chrono::Utc::now();
    Ok(CoreIdTokenClaims::new(
        IssuerUrl::new(issuer.into())?,
        audiences
            .iter()
            .map(|aud| Audience::new((*aud).into()))
            .collect(),
        now + chrono::TimeDelta::minutes(5),
        now,
        StandardClaims::new(SubjectIdentifier::new("fixture-subject".into())),
        openidconnect::EmptyAdditionalClaims {},
    )
    .set_nonce(Some(Nonce::new(nonce.into())))
    .set_authorized_party(azp.map(|party| ClientId::new(party.into()))))
}

fn response(
    key: &CoreEdDsaPrivateSigningKey,
    claims: CoreIdTokenClaims,
    returned_access: &str,
) -> Result<CoreTokenResponse, Box<dyn std::error::Error>> {
    let id_token = CoreIdToken::new(
        claims,
        key,
        CoreJwsSigningAlgorithm::EdDsa,
        Some(&AccessToken::new(ACCESS.into())),
        None,
    )?;
    Ok(CoreTokenResponse::new(
        AccessToken::new(returned_access.into()),
        CoreTokenType::Bearer,
        CoreIdTokenFields::new(Some(id_token), EmptyExtraTokenFields {}),
    ))
}

#[test]
fn issuer_assigned_project_audiences_require_exact_authorized_party() -> TestResult {
    let key = signing_key()?;
    let flow = flow(&key)?;
    let nonce = Nonce::new(NONCE.into());
    let valid = response(
        &key,
        claims(
            ISSUER,
            &[CLIENT, "project-id", "sibling-client"],
            Some(CLIENT),
            NONCE,
        )?,
        ACCESS,
    )?;
    let identity = flow
        .verify_identity(&valid, &nonce)
        .map_err(|e| format!("valid multi-audience identity rejected: {e:?}"))?;
    assert_eq!(identity.principal.subject(), "fixture-subject");
    for (audiences, azp) in [
        (vec![CLIENT, "project-id"], None),
        (vec![CLIENT, "project-id"], Some("sibling-client")),
        (vec!["project-id"], Some(CLIENT)),
        (vec![CLIENT], Some("sibling-client")),
    ] {
        let invalid = response(&key, claims(ISSUER, &audiences, azp, NONCE)?, ACCESS)?;
        assert!(
            flow.verify_identity(&invalid, &nonce).is_err(),
            "wrong authorized party or missing audience accepted"
        );
    }
    Ok(())
}

#[test]
fn single_audience_cannot_name_another_authorized_party() -> TestResult {
    let key = signing_key()?;
    let flow = flow(&key)?;
    let token = response(
        &key,
        claims(ISSUER, &[CLIENT], Some("other-client"), NONCE)?,
        ACCESS,
    )?;
    assert!(
        flow.verify_identity(&token, &Nonce::new(NONCE.into()))
            .is_err()
    );
    Ok(())
}

#[test]
fn signed_identity_retains_signature_issuer_nonce_expiry_and_access_hash_checks() -> TestResult {
    let key = signing_key()?;
    let wrong_key = signing_key()?;
    let flow = flow(&key)?;
    let nonce = Nonce::new(NONCE.into());
    let valid = response(&key, claims(ISSUER, &[CLIENT], None, NONCE)?, ACCESS)?;
    assert!(flow.verify_identity(&valid, &nonce).is_ok());
    let invalid = [
        response(
            &wrong_key,
            claims(ISSUER, &[CLIENT], Some(CLIENT), NONCE)?,
            ACCESS,
        )?,
        response(
            &key,
            claims(
                "https://wrong-issuer.example",
                &[CLIENT],
                Some(CLIENT),
                NONCE,
            )?,
            ACCESS,
        )?,
        response(
            &key,
            claims(ISSUER, &[CLIENT], Some(CLIENT), "wrong-nonce")?,
            ACCESS,
        )?,
        response(
            &key,
            claims(ISSUER, &[CLIENT], Some(CLIENT), NONCE)?
                .set_expiration(chrono::Utc::now() - chrono::TimeDelta::seconds(1)),
            ACCESS,
        )?,
        response(
            &key,
            claims(ISSUER, &[CLIENT], Some(CLIENT), NONCE)?,
            "wrong-access-token",
        )?,
    ];
    for token in invalid {
        assert!(flow.verify_identity(&token, &nonce).is_err());
    }
    Ok(())
}

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use std::sync::Arc;
use tower::ServiceExt;

fn browser_app(flow: OidcFlow) -> axum::Router {
    let sessions = Arc::new(crate::browser_sessions::BrowserSessions::new(
        Arc::new(crate::live_routes::SystemClock::default()),
        4,
    ));
    crate::browser_http::router(Arc::new(crate::browser_http::BrowserAuth::new(
        sessions,
        Arc::new(flow),
    )))
}

#[tokio::test]
async fn malformed_or_unbound_callback_returns_to_console_without_provider_text() -> TestResult {
    let app = browser_app(flow(&signing_key()?)?);
    for uri in [
        "/auth/callback",
        "/auth/callback?error=access_denied&error_description=untrusted-provider-message",
        "/auth/callback?code=fixture-code&state=unknown",
    ] {
        let result = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty())?)
            .await?;
        assert_eq!(result.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            result
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("/devices?auth_error=failed")
        );
        assert_eq!(
            result
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        assert!(
            result
                .headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .all(|v| !v.to_str().unwrap_or("").starts_with("__Host-rdc_session="))
        );
        assert!(
            axum::body::to_bytes(result.into_body(), 1024)
                .await?
                .is_empty()
        );
    }
    Ok(())
}

#[tokio::test]
async fn disabled_browser_auth_reports_unconfigured_and_navigation_recovers() -> TestResult {
    let app = crate::browser_http::mount_optional(axum::Router::new(), None);
    let response = app
        .clone()
        .oneshot(Request::builder().uri("/auth/me").body(Body::empty())?)
        .await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        response
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let response = app
        .oneshot(Request::builder().uri("/auth/login").body(Body::empty())?)
        .await?;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        response
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/devices?auth_error=unconfigured")
    );
    Ok(())
}

fn cookie_pair(
    headers: &axum::http::HeaderMap,
    name: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let prefix = format!("{name}=");
    headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|value| value.starts_with(&prefix))
        .and_then(|value| value.split(';').next())
        .map(str::to_owned)
        .ok_or_else(|| "expected fixture cookie missing".into())
}

async fn browser_get(
    app: &axum::Router,
    uri: &str,
    cookie: Option<&str>,
) -> Result<axum::response::Response, Box<dyn std::error::Error>> {
    let mut request = Request::builder().uri(uri);
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    Ok(app.clone().oneshot(request.body(Body::empty())?).await?)
}

fn location(response: &axum::response::Response) -> Result<&str, Box<dyn std::error::Error>> {
    Ok(response
        .headers()
        .get(header::LOCATION)
        .ok_or("redirect missing")?
        .to_str()?)
}

struct LoginRequest {
    cookie: String,
    state: String,
    nonce: String,
    challenge: String,
}

async fn begin_login(app: &axum::Router) -> Result<LoginRequest, Box<dyn std::error::Error>> {
    let login = browser_get(app, "/auth/login", None).await?;
    assert_eq!(login.status(), StatusCode::SEE_OTHER);
    let url = openidconnect::url::Url::parse(location(&login)?)?;
    let params: BTreeMap<String, String> = url.query_pairs().into_owned().collect();
    assert_eq!(
        params.get("code_challenge_method").map(String::as_str),
        Some("S256")
    );
    assert_eq!(params.get("scope").map(String::as_str), Some("openid"));
    Ok(LoginRequest {
        cookie: cookie_pair(login.headers(), "__Host-rdc_login")?,
        state: params.get("state").ok_or("state missing")?.clone(),
        nonce: params.get("nonce").ok_or("nonce missing")?.clone(),
        challenge: params
            .get("code_challenge")
            .ok_or("challenge missing")?
            .clone(),
    })
}

fn callback_uri(state: &str, fields: &[(&str, &str)]) -> String {
    let query = openidconnect::url::form_urlencoded::Serializer::new(String::new())
        .append_pair("state", state)
        .extend_pairs(fields)
        .finish();
    format!("/auth/callback?{query}")
}

#[tokio::test]
async fn provider_denial_consumes_the_login_and_never_exposes_error_description() -> TestResult {
    let app = browser_app(flow(&signing_key()?)?);
    let login = begin_login(&app).await?;
    let uri = callback_uri(
        &login.state,
        &[
            ("error", "access_denied"),
            ("error_description", "sensitive provider text"),
        ],
    );
    let denied = browser_get(&app, &uri, Some(&login.cookie)).await?;
    assert_eq!(denied.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&denied)?, "/devices?auth_error=cancelled");
    assert!(cookie_pair(denied.headers(), "__Host-rdc_login")?.ends_with('='));
    let replay = browser_get(&app, &uri, Some(&login.cookie)).await?;
    assert_eq!(location(&replay)?, "/devices?auth_error=failed");
    Ok(())
}

// Real TLS and SDK code exchange against a synthetic provider. All keys, codes,
// users and cookies are confined to this test, not a production identity system.
struct HttpsFixture {
    listener: tokio::net::TcpListener,
    acceptor: tokio_rustls::TlsAcceptor,
    client: reqwest::Client,
    issuer: String,
}
impl HttpsFixture {
    async fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let issuer = format!("https://{}", listener.local_addr()?);
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()])?;
        let tls = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into(),
        )?;
        let client = reqwest::Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .add_root_certificate(reqwest::Certificate::from_der(cert.der().as_ref())?)
            .timeout(Duration::from_secs(5))
            .build()?;
        Ok(Self {
            listener,
            acceptor: tokio_rustls::TlsAcceptor::from(Arc::new(tls)),
            client,
            issuer,
        })
    }

    fn serve_once(self, provider: axum::Router) -> tokio::task::JoinHandle<Result<(), String>> {
        tokio::spawn(async move {
            let serve = async move {
                let (socket, _) = self.listener.accept().await.map_err(|e| e.to_string())?;
                let tls = self
                    .acceptor
                    .accept(socket)
                    .await
                    .map_err(|e| e.to_string())?;
                let builder = hyper_util::server::conn::auto::Builder::new(
                    hyper_util::rt::TokioExecutor::new(),
                );
                builder
                    .serve_connection(
                        hyper_util::rt::TokioIo::new(tls),
                        hyper_util::service::TowerToHyperService::new(provider),
                    )
                    .await
                    .map_err(|e| e.to_string())
            };
            tokio::time::timeout(Duration::from_secs(10), serve)
                .await
                .map_err(|_| "fixture HTTPS exchange timed out".to_owned())?
        })
    }
}

fn token_endpoint(challenge: String, token: serde_json::Value) -> axum::Router {
    use axum::{Form, Json, response::IntoResponse, routing::post};
    axum::Router::new().route(
        "/token",
        post(move |Form(params): Form<BTreeMap<String, String>>| {
            let challenge = challenge.clone();
            let token = token.clone();
            async move {
                let valid = params.get("client_id").map(String::as_str) == Some(CLIENT)
                    && params.get("code").map(String::as_str) == Some("fixture-code")
                    && params.get("grant_type").map(String::as_str) == Some("authorization_code")
                    && params.get("redirect_uri").map(String::as_str)
                        == Some("https://rdc.example/auth/callback")
                    && !params.contains_key("client_secret")
                    && params.get("code_verifier").is_some_and(|v| {
                        base64::engine::general_purpose::URL_SAFE_NO_PAD
                            .encode(Sha256::digest(v.as_bytes()))
                            == challenge
                    });
                if valid {
                    ([(header::CONNECTION, "close")], Json(token)).into_response()
                } else {
                    (
                        StatusCode::BAD_REQUEST,
                        [(header::CONNECTION, "close")],
                        Json(serde_json::json!({"error":"invalid_grant"})),
                    )
                        .into_response()
                }
            }
        }),
    )
}

async fn verify_session_and_logout(app: &axum::Router, cookie: &str, issuer: &str) -> TestResult {
    let me = browser_get(app, "/auth/me", Some(cookie)).await?;
    assert_eq!(me.status(), StatusCode::OK);
    let data: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(me.into_body(), 4096).await?)?;
    assert_eq!(data["issuer"], issuer);
    assert_eq!(data["subject"], "fixture-subject");
    assert!(data.get("id_token").is_none());
    assert!(data.get("access_token").is_none());
    let csrf = data["csrf_token"].as_str().ok_or("CSRF missing")?;
    assert_eq!(csrf.len(), 43);
    for (origin, expected) in [
        ("https://foreign.example", StatusCode::FORBIDDEN),
        ("https://rdc.example", StatusCode::NO_CONTENT),
    ] {
        let logout = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/auth/logout")
                    .header(header::COOKIE, cookie)
                    .header(header::ORIGIN, origin)
                    .header("x-rdc-csrf", csrf)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(logout.status(), expected);
    }
    assert_eq!(
        browser_get(app, "/auth/me", Some(cookie)).await?.status(),
        StatusCode::UNAUTHORIZED
    );
    Ok(())
}

#[tokio::test]
async fn signed_multi_audience_code_exchange_creates_real_bff_session_and_rejects_replay()
-> TestResult {
    let key = signing_key()?;
    let fixture = HttpsFixture::new().await?;
    let issuer = fixture.issuer.clone();
    let config = OidcConfig::new(issuer.clone(), CLIENT.into(), "https://rdc.example".into())?;
    let flow = OidcFlow::from_metadata(config, fixture.client.clone(), metadata(&issuer, &key)?)
        .map_err(|e| format!("fixture configuration: {e:?}"))?;
    let app = browser_app(flow);
    let login = begin_login(&app).await?;
    let token = response(
        &key,
        claims(
            &issuer,
            &[CLIENT, "project-id", "sibling-client"],
            Some(CLIENT),
            &login.nonce,
        )?,
        ACCESS,
    )?;
    let provider = fixture.serve_once(token_endpoint(
        login.challenge,
        serde_json::to_value(token)?,
    ));
    let uri = callback_uri(&login.state, &[("code", "fixture-code")]);
    let callback = browser_get(&app, &uri, Some(&login.cookie)).await?;
    provider
        .await?
        .map_err(|e| format!("fixture provider: {e}"))?;
    assert_eq!(callback.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&callback)?, "/devices");
    let session = cookie_pair(callback.headers(), "__Host-rdc_session")?;
    assert!(cookie_pair(callback.headers(), "__Host-rdc_login")?.ends_with('='));
    assert!(
        callback
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .all(|v| v.to_str().is_ok_and(|v| v
                .contains("Secure; HttpOnly; SameSite=Lax; Path=/")
                && !v.contains(ACCESS)))
    );
    let replay = browser_get(&app, &uri, Some(&login.cookie)).await?;
    assert_eq!(location(&replay)?, "/devices?auth_error=failed");
    assert!(cookie_pair(replay.headers(), "__Host-rdc_session").is_err());
    verify_session_and_logout(&app, &session, &issuer).await
}

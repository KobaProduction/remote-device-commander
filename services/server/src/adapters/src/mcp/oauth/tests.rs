use super::*;
use axum::{
    body::Body,
    http::{Request, StatusCode, header},
    routing::post,
};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn config() -> Result<OidcConfig, &'static str> {
    OidcConfig::new(
        "https://issuer.example".into(),
        "browser-client".into(),
        "https://rdc.example".into(),
    )
}

#[tokio::test]
async fn public_discovery_and_challenge_are_bound_to_the_exact_resource() -> TestResult {
    let auth = McpOAuth::new(&config()?, None)?;
    let app = auth.protect(Router::new().route("/mcp", post(|| async { StatusCode::OK })));
    for path in [
        "/.well-known/oauth-protected-resource/mcp",
        "/.well-known/oauth-protected-resource",
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .header(header::HOST, "rdc.example")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let metadata: Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(metadata["resource"], "https://rdc.example/mcp");
        assert_eq!(
            metadata["authorization_servers"],
            serde_json::json!(["https://issuer.example"])
        );
        assert_eq!(
            metadata["bearer_methods_supported"],
            serde_json::json!(["header"])
        );
        assert_eq!(
            metadata["scopes_supported"],
            json!(["openid", "profile", "email", "offline_access"])
        );
    }
    for credential in [
        None,
        Some("Bearer rdc-local-fixture-token"),
        Some("Bearer malformed.jwt.token"),
    ] {
        let mut request = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header(header::HOST, "rdc.example");
        if let Some(value) = credential {
            request = request.header(header::AUTHORIZATION, value);
        }
        let response = app.clone().oneshot(request.body(Body::empty())?).await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let challenge = response
            .headers()
            .get(header::WWW_AUTHENTICATE)
            .ok_or("missing challenge")?
            .to_str()?;
        assert!(challenge.contains(
            "resource_metadata=\"https://rdc.example/.well-known/oauth-protected-resource/mcp\""
        ));
        assert_eq!(
            challenge.contains("error=\"invalid_token\""),
            credential.is_some()
        );
    }
    Ok(())
}

#[test]
fn default_resource_audience_is_existing_public_client() -> TestResult {
    let c = config()?;
    let auth = McpOAuth::new(&c, None)?;
    assert_eq!(auth.audience, c.client_id());
    assert_eq!(auth.issuer, c.issuer());
    assert_eq!(auth.origin(), c.origin());
    assert_eq!(
        auth.scopes,
        vec!["openid", "profile", "email", "offline_access"]
    );
    let invalid = OidcConfig::new(
        "https://issuer.example".into(),
        "bad audience".into(),
        "https://rdc.example".into(),
    )?;
    assert!(McpOAuth::new(&invalid, None).is_err());
    Ok(())
}

#[tokio::test]
async fn explicit_project_audience_drives_scope_and_jwt_resource_check() -> TestResult {
    let c = config()?;
    let mut auth = McpOAuth::new(&c, Some("rdc-project"))?;
    assert_eq!(auth.audience, "rdc-project");
    let scope = "urn:zitadel:iam:org:project:id:rdc-project:aud";
    assert_eq!(
        auth.metadata()["scopes_supported"],
        json!(["openid", "profile", "email", "offline_access", scope])
    );
    let expected = format!("scope=\"openid profile email offline_access {scope}\"");
    assert!(auth.challenge.to_str()?.contains(&expected));
    assert!(auth.invalid_challenge.to_str()?.contains(&expected));
    assert!(McpOAuth::new(&c, Some("other:aud\" invalid")).is_err());
    assert!(McpOAuth::new(&c, Some(c.client_id())).is_err());
    auth.cache = cached_auth()?.cache;
    let mut claims = access_claims("account-a")?;
    claims["aud"] = json!(["dcr-project", "dynamic-client", "rdc-project"]);
    claims["azp"] = json!("dynamic-client");
    assert!(auth.verify(&signed(&claims)?).await.is_ok());
    // A provider-signed token from another project must not qualify merely
    // because it contains the browser client ID or the DCR project ID.
    claims["aud"] = json!(["dcr-project", "dynamic-client", "browser-client"]);
    assert_eq!(
        auth.verify(&signed(&claims)?).await.err(),
        Some(VerifyError::InvalidAudience)
    );
    Ok(())
}

// Synthetic fixture generated exclusively for offline tests; never a deployed key.
const TEST_RSA_DER: &str = "MIIEpQIBAAKCAQEAud1K1dOuKh8Cizl920evgTVCN6pdj2ITsbyd/K5WOiYuWsPjjieU98dtxNxndzQtLqykPHpa2jUP1rXBTOwHbb3h22gmASt+vM8RWe4NbGePpPdzLS4myQHKo+wNu6yiNydZBG27eS8oQFuRTbKkhHV9/9sV6y45L+v8f4/v8w/wHZ6Il59gC1S6gU274zMwuI4cFH5fu06c+hsdrZ+hp7XfA7aVSn+6Ui7q0SSLumdbzjhtZa3qSfeZclCmF0aPNx9rxEYupTgW+Wt7lkoEJ+aFTXlem8I/+9fFeuPwB4fwpjzpxd/smle0/jBtCeQdokh2Z40ql/yDVEuHVi9vlwIDAQABAoIBADmVgpiB901MgzzASKp16L2m0wetDESelcx0zBvbpZJpfuYXF7rUr5Ye3vbldFbdvvvdeBrWq6w8UVZrxGJBJEIPWNjhyRiGscLsgosyskz6PupU0gXW7SRMnkwwF8ckArQEyFMTbkhq4FUkKX4BkXAKeMmaxo0xKn2a5wVcgnJy3zULfl8wNF8Z67HT8O/v0SHVv+CyoUuhZxek/E1mKR50Wtl+2rPKewgNZkNlZ27Jy7WMLph/dP3EP5keWUJAhY2BsqZsZp0Ng0gXI/uuZsTxMPJZlJlGfbZItcbSMw5+f3R6GZzRvABqkPPC3lCeyogTw7CFayg8XHcsu6hdEWUCgYEA8wcgQ/Qd3gWWFC5jkNy510uPrXjw6rShZiouP8xrYFRddtXFgmNPPzJYp9shtzTpQFGpT6Gg6Tl+DrwCqk+lEs3xUxuMKCJhGr3PTV9Kf3DCGQbQ7MGcCynDP0KEGV8HVWro6NRe0B7/4DwlPCodaBnitR2fCAVAHvVNHUXWF9sCgYEAw8kNVsRKyco0s42KV/Y+iCyprzY/MVr9ix8gxLWOODo3xGcisLdTsoyE53kqAwYXfZRAPRG/SDI0XpknztMWhcjaYH+JGXYpKqXnNcaOA+Aza+9g43CX9MzBFv3d9vBMVYWu8cIMsnizauWQFcRYmEinXsdPPW0mrn/l9o90QfUCgYEAueI2dKNwgNRHAXKl5zRc1ObPo4DAzNSSKsGSlGu3qXt97Zn+swdgotbQZrs+I5JN4ktTtDvNBvZZi82UQE4g1aw9rDKC1mPNYBXUTLrZEXbejyPeg2hnAUbVNzqaLYm440WdlhBx4MAFOK7oUAdqbKh39c4NSKYzcDpx3DUBV0cCgYEAib8BaINwTuq6C33Q0LRKKIqr078p1LK84c3Dw0ItTnf/VmptqMFC3MMqmqTPnxMBIfRVAeJjnwrbd5bvv/8ZwISgx/XS4pwUuJHCyz3oGuf5pb3kgABumOgaDfAM47kLK7yDakppnoN3UAU1S2s6HeI4B2HY6VHLPkhz5fXmCKUCgYEAiweu08FmVG57m0ldQ4Sd5unxHe0JZRz9A1MN6Ae0vJ0kg4D+i/EYQPN1dObrBD5PaOdSC56HZDg4bAxCe1yliZaCrWUl9v45821VtHY1gBJmDOb6/I6xrLDJBfXZBqAF7ns3Dgv4alHdwwBrRlfVSxK6kNpPwM7d8mpAwxAxU+4=";
const TEST_RSA_N: &str = "ud1K1dOuKh8Cizl920evgTVCN6pdj2ITsbyd_K5WOiYuWsPjjieU98dtxNxndzQtLqykPHpa2jUP1rXBTOwHbb3h22gmASt-vM8RWe4NbGePpPdzLS4myQHKo-wNu6yiNydZBG27eS8oQFuRTbKkhHV9_9sV6y45L-v8f4_v8w_wHZ6Il59gC1S6gU274zMwuI4cFH5fu06c-hsdrZ-hp7XfA7aVSn-6Ui7q0SSLumdbzjhtZa3qSfeZclCmF0aPNx9rxEYupTgW-Wt7lkoEJ-aFTXlem8I_-9fFeuPwB4fwpjzpxd_smle0_jBtCeQdokh2Z40ql_yDVEuHVi9vlw";

fn cached_auth() -> Result<McpOAuth, Box<dyn std::error::Error>> {
    let mut auth = McpOAuth::new(&config()?, None)?;
    let keys: JwkSet = serde_json::from_value(json!({"keys":[
        {"kty":"RSA","use":"sig","alg":"RS256","kid":"fixture","n":TEST_RSA_N,"e":"AQAB"}
    ]}))?;
    auth.cache.get_mut().current = Some(CachedKeys {
        fetched: Instant::now(),
        keys,
    });
    auth.cache.get_mut().last_attempt = Some(Instant::now());
    Ok(auth)
}

fn signed(claims: &Value) -> Result<String, Box<dyn std::error::Error>> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let key = STANDARD.decode(TEST_RSA_DER)?;
    let mut header = jsonwebtoken::Header::new(Algorithm::RS256);
    header.kid = Some("fixture".into());
    Ok(jsonwebtoken::encode(
        &header,
        claims,
        &jsonwebtoken::EncodingKey::from_rsa_der(&key),
    )?)
}

fn access_claims(subject: &str) -> Result<Value, Box<dyn std::error::Error>> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    Ok(json!({
        "iss":"https://issuer.example","sub":subject,
        "aud":["rdc-project","chat-client","browser-client"],"azp":"chat-client",
        "iat":now-1,"nbf":now-1,"exp":now+300,"jti":"synthetic-access"
    }))
}

#[tokio::test]
async fn same_project_clients_do_not_need_server_side_registration_ids() -> TestResult {
    let auth = cached_auth()?;
    for client in ["chat-client", "another-mcp-client", "browser-client"] {
        let mut claims = access_claims("account-a")?;
        claims["aud"] = json!([
            "browser-client",
            "chat-client",
            "another-mcp-client",
            "rdc-project"
        ]);
        claims["azp"] = json!(client);
        claims["client_id"] = json!(client);
        let token = signed(&claims)?;
        let identity = auth
            .verify(&token)
            .await
            .map_err(|e| format!("same-project access token rejected: {e:?}"))?;
        assert_eq!(identity.subject(), "account-a");
    }
    Ok(())
}

#[tokio::test]
async fn token_rejections_distinguish_safe_failure_categories() -> TestResult {
    let auth = cached_auth()?;
    assert_eq!(
        auth.verify("synthetic-opaque-token")
            .await
            .err()
            .map(VerifyError::reason),
        Some("invalid_token_format")
    );
    for (field, value, reason) in [
        ("aud", json!(["different-project"]), "invalid_audience"),
        ("iss", json!("https://other.example"), "invalid_issuer"),
        ("exp", json!(1), "expired"),
        ("nbf", json!(u64::MAX), "not_yet_valid"),
        ("jti", json!(""), "invalid_claims"),
        ("azp", json!("another-project-client"), "invalid_claims"),
        ("nonce", json!("synthetic-id-token"), "invalid_claims"),
    ] {
        let mut claims = access_claims("account-a")?;
        claims[field] = value;
        assert_eq!(
            auth.verify(&signed(&claims)?)
                .await
                .err()
                .map(VerifyError::reason),
            Some(reason),
            "{field}"
        );
    }
    Ok(())
}

async fn mcp_call(
    app: Router,
    token: &str,
    name: &str,
    arguments: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::HOST, "rdc.example")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json, text/event-stream")
                .header("MCP-Protocol-Version", "2025-11-25")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(
                    json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":name,"arguments":arguments}})
                    .to_string(),
                ))?,
        )
        .await?;
    let status = response.status();
    let body = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        if body.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(&body)?
        },
    ))
}

#[tokio::test]
async fn signed_user_access_tokens_reach_real_mcp_tools_with_disjoint_device_grants() -> TestResult
{
    use super::super::caller_tests::fixture_with_config;
    let (routes, _) = fixture_with_config(
        rmcp::transport::streamable_http_server::StreamableHttpServerConfig::default()
            .with_allowed_hosts(["rdc.example"])
            .with_allowed_origins(["https://rdc.example"]),
    )?;
    let app = cached_auth()?.protect(routes);
    for (subject, device) in [
        ("account-a", "00000000-0000-0000-0000-000000000001"),
        ("account-b", "00000000-0000-0000-0000-000000000002"),
    ] {
        let token = signed(&access_claims(subject)?)?;
        let (status, response) = mcp_call(app.clone(), &token, "list_devices", json!({})).await?;
        assert_eq!(status, StatusCode::OK);
        let inventory: Value = serde_json::from_str(
            response["result"]["content"][0]["text"]
                .as_str()
                .ok_or("missing MCP inventory")?,
        )?;
        let devices = inventory["devices"]
            .as_array()
            .ok_or("missing device list")?;
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0]["device_uuid"], device);
    }
    let token = signed(&access_claims("account-b")?)?;
    let (status, response) = mcp_call(
        app,
        &token,
        "start_process",
        json!({
            "device_uuid":"00000000-0000-0000-0000-000000000001","command":"must-not-run"
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(response["result"]["content"][0]["text"], "NOT_FOUND");
    Ok(())
}

#[tokio::test]
async fn invalid_signed_access_tokens_and_id_tokens_fail_closed() -> TestResult {
    let app =
        cached_auth()?.protect(Router::new().route("/mcp", post(|| async { StatusCode::OK })));
    let good = access_claims("account-a")?;
    for (field, value) in [
        ("iss", json!("https://other.example")),
        ("aud", json!(["other-project"])),
        // Even a signed token with a project audience is not sufficient if
        // the configured RDC client ID is missing.
        ("aud", json!(["rdc-project", "chat-client"])),
        ("azp", json!("unlisted-client")),
        ("azp", json!("")),
        ("client_id", json!("other-client")),
        ("exp", json!(1)),
        ("nbf", json!(u64::MAX)),
        ("jti", json!("")),
        ("nonce", json!("id-token-nonce")),
        ("auth_time", json!(1)),
        ("act", json!({"sub":"delegated"})),
    ] {
        let mut claims = good.clone();
        claims[field] = value;
        let token = signed(&claims)?;
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header(header::HOST, "rdc.example")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{field}");
        assert!(response.headers().contains_key(header::WWW_AUTHENTICATE));
    }
    let mut id = good.clone();
    let fields = id.as_object_mut().ok_or("fixture object")?;
    fields.remove("jti");
    fields.remove("nbf");
    let token = signed(&id)?;
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::HOST, "rdc.example")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    // Alter the signature without altering the authenticated claims.
    let token = signed(&good)?;
    let (prefix, signature) = token.rsplit_once('.').ok_or("missing signature")?;
    let replacement = if signature.starts_with('A') { "B" } else { "A" };
    let token = format!("{prefix}.{replacement}{}", &signature[1..]);
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::HOST, "rdc.example")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test]
async fn discovery_and_mcp_reject_untrusted_host_or_origin() -> TestResult {
    let app =
        cached_auth()?.protect(Router::new().route("/mcp", post(|| async { StatusCode::OK })));
    for (host, origin, status) in [
        ("attacker.example", None, StatusCode::MISDIRECTED_REQUEST),
        (
            "rdc.example",
            Some("https://attacker.example"),
            StatusCode::FORBIDDEN,
        ),
    ] {
        let mut request = Request::builder()
            .uri(METADATA_PATH)
            .header(header::HOST, host);
        if let Some(origin) = origin {
            request = request.header(header::ORIGIN, origin);
        }
        assert_eq!(
            app.clone()
                .oneshot(request.body(Body::empty())?)
                .await?
                .status(),
            status
        );
    }
    let request = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, "rdc.example")
        .header(header::AUTHORIZATION, "Bearer a")
        .header(header::AUTHORIZATION, "Bearer b")
        .body(Body::empty())?;
    assert_eq!(
        app.oneshot(request).await?.status(),
        StatusCode::UNAUTHORIZED
    );
    Ok(())
}

const RESOURCE_ID: &str = "fixture-resource";
fn resource_key_json(client_id: &str) -> String {
    json!({
        "type": "application",
        "clientId": client_id,
        "appId": "fixture-application",
        "keyId": "fixture-machine-key",
        "key": format!("-----BEGIN RSA PRIVATE KEY-----\n{TEST_RSA_DER}\n-----END RSA PRIVATE KEY-----\n"),
    })
    .to_string()
}

fn introspection_response(issuer: &str, subject: &str) -> Value {
    // Match ZITADEL's RFC 7662 response, including auth_time and amr,
    // which legitimately appear in introspection but not the local JWT profile.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |v| v.as_secs());
    json!({
        "active": true, "iss": issuer, "sub": subject,
        "aud": ["browser-client", "chat-client", RESOURCE_ID, "rdc-project"],
        "client_id": "chat-client", "token_type": "Bearer", "scope": "openid offline_access",
        "iat": now.saturating_sub(1), "nbf": now.saturating_sub(1), "exp": now+300,
        "jti": "synthetic-access", "auth_time": now.saturating_sub(5), "amr": ["pwd"]
    })
}

// Verify the actual assertion signature and provider-specific claim contract.
fn assertion_id(
    issuer: &str,
    headers: &HeaderMap,
    form: &std::collections::BTreeMap<String, String>,
) -> Option<String> {
    if headers.contains_key(header::AUTHORIZATION)
        || form.contains_key("client_secret")
        || form.get("client_assertion_type").map(String::as_str)
            != Some("urn:ietf:params:oauth:client-assertion-type:jwt-bearer")
        || form.get("token_type_hint").map(String::as_str) != Some("access_token")
    {
        return None;
    }
    let assertion = form.get("client_assertion")?;
    let header = decode_header(assertion).ok()?;
    if header.alg != Algorithm::RS256 || header.kid.as_deref() != Some("fixture-machine-key") {
        return None;
    }
    let mut validation = Validation::new(Algorithm::RS256);
    validation.leeway = 0;
    validation.set_issuer(&[RESOURCE_ID]);
    validation.sub = Some(RESOURCE_ID.into());
    validation.set_audience(&[issuer]);
    validation.set_required_spec_claims(&["iss", "sub", "aud", "exp", "iat", "jti"]);
    let key = DecodingKey::from_rsa_components(TEST_RSA_N, "AQAB").ok()?;
    let claims = decode::<Value>(assertion, &key, &validation).ok()?.claims;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let iat = claims.get("iat")?.as_u64()?;
    let exp = claims.get("exp")?.as_u64()?;
    let id = claims.get("jti")?.as_str()?;
    if iat > now || exp <= now || exp.checked_sub(iat)? != 60 || uuid::Uuid::parse_str(id).is_err()
    {
        return None;
    }
    Some(id.to_owned())
}

fn introspection_provider(issuer: &str) -> Router {
    use axum::{Form, Json, response::IntoResponse};
    use std::{
        collections::{BTreeMap, HashSet},
        sync::{Arc, Mutex},
    };
    let assertions = Arc::new(Mutex::new(HashSet::<String>::new()));
    let metadata = json!({
        "issuer": issuer, "introspection_endpoint": format!("{issuer}/introspect")
    });
    let issuer = issuer.to_owned();
    Router::new()
        .route(
            "/.well-known/openid-configuration",
            get(move || {
                let metadata = metadata.clone();
                async move { Json(metadata) }
            }),
        )
        .route(
            "/introspect",
            post(
                move |headers: HeaderMap, Form(form): Form<BTreeMap<String, String>>| {
                    let issuer = issuer.clone();
                    let assertions = assertions.clone();
                    async move {
                        let Some(id) = assertion_id(&issuer, &headers, &form) else {
                            return StatusCode::UNAUTHORIZED.into_response();
                        };
                        if !assertions.lock().is_ok_and(|mut seen| seen.insert(id)) {
                            return StatusCode::UNAUTHORIZED.into_response();
                        }
                        let mut value = introspection_response(&issuer, "account-a");
                        match form.get("token").map(String::as_str) {
                            Some("opaque-account-a") => {}
                            Some("opaque-account-b") => value["sub"] = json!("account-b"),
                            Some("opaque-dcr-account-a" | "opaque-dcr-account-b") => {
                                // ZITADEL adds the requested project ID, not every
                                // application ID in that other project.
                                value["aud"] = json!(["dcr-project", "dynamic-client", "rdc-project"]);
                                value["client_id"] = json!("dynamic-client");
                                value["scope"] = json!("openid offline_access urn:zitadel:iam:org:project:id:rdc-project:aud");
                                if form.get("token").map(String::as_str) == Some("opaque-dcr-account-b") {
                                    value["sub"] = json!("account-b");
                                }
                            }
                            Some("active-dcr-wrong-project") => {
                                value["aud"] = json!(["dcr-project", "dynamic-client", "browser-client"]);
                                value["client_id"] = json!("dynamic-client");
                            }
                            Some("wrong-audience") => value["aud"] = json!(["chat-client"]),
                            Some("wrong-issuer") => value["iss"] = json!("https://other.example"),
                            Some("expired") => value["exp"] = json!(1),
                            Some("delegated") => value["act"] = json!({"sub":"other"}),
                            Some("missing-client") => value["client_id"] = json!(""),
                            Some("provider-error") => {
                                return StatusCode::BAD_GATEWAY.into_response();
                            }
                            _ => value = json!({"active":false}),
                        }
                        Json(value).into_response()
                    }
                },
            ),
        )
}

#[tokio::test]
async fn opaque_access_tokens_reach_real_mcp_tools_through_authenticated_introspection()
-> TestResult {
    use super::super::caller_tests::fixture_with_issuer;
    use crate::test_https::HttpsFixture;
    let fixture = HttpsFixture::new().await?;
    let issuer = fixture.issuer.clone();
    let config = OidcConfig::new(
        issuer.clone(),
        "browser-client".into(),
        "https://rdc.example".into(),
    )?;
    let mut auth = McpOAuth::from_resource_settings(
        &config,
        Some("rdc-project"),
        Some(&resource_key_json(RESOURCE_ID)),
    )?;
    // A cached valid JWT key must not permit bypass of introspection.
    auth.cache = cached_auth()?.cache;
    auth.http = fixture.client.clone();
    let provider = fixture.serve_once(introspection_provider(&issuer));
    let (routes, _) = fixture_with_issuer(
        rmcp::transport::streamable_http_server::StreamableHttpServerConfig::default()
            .with_allowed_hosts(["rdc.example"])
            .with_allowed_origins(["https://rdc.example"]),
        &issuer,
    )?;
    let app = auth.protect(routes);
    for (token, device) in [
        ("opaque-account-a", "00000000-0000-0000-0000-000000000001"),
        ("opaque-account-b", "00000000-0000-0000-0000-000000000002"),
        (
            "opaque-dcr-account-a",
            "00000000-0000-0000-0000-000000000001",
        ),
        (
            "opaque-dcr-account-b",
            "00000000-0000-0000-0000-000000000002",
        ),
    ] {
        let (status, response) = mcp_call(app.clone(), token, "list_devices", json!({})).await?;
        assert_eq!(status, StatusCode::OK, "valid opaque access token rejected");
        let inventory: Value = serde_json::from_str(
            response["result"]["content"][0]["text"]
                .as_str()
                .ok_or("missing MCP inventory")?,
        )?;
        let devices = inventory["devices"]
            .as_array()
            .ok_or("missing device list")?;
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0]["device_uuid"], device);
    }
    for token in [
        "inactive",
        "opaque-dcr-unscoped",
        "active-dcr-wrong-project",
        "wrong-audience",
        "wrong-issuer",
        "expired",
        "delegated",
        "missing-client",
    ] {
        let (status, _) = mcp_call(app.clone(), token, "list_devices", json!({})).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{token}");
    }
    let (status, _) = mcp_call(app.clone(), "provider-error", "list_devices", json!({})).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let mut claims = access_claims("account-a")?;
    claims["iss"] = json!(issuer);
    let locally_valid = signed(&claims)?;
    let (status, _) = mcp_call(app.clone(), &locally_valid, "list_devices", json!({})).await?;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "inactive JWT must not fall back to local verification"
    );
    let (status, response) = mcp_call(
        app,
        "opaque-dcr-account-b",
        "start_process",
        json!({"device_uuid":"00000000-0000-0000-0000-000000000001","command":"must-not-run"}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(response["result"]["content"][0]["text"], "NOT_FOUND");
    provider.abort();
    Ok(())
}

#[test]
fn machine_application_key_is_complete_and_independent() -> TestResult {
    let c = config()?;
    let key = resource_key_json(RESOURCE_ID);
    assert!(
        McpOAuth::from_resource_settings(&c, None, None)?
            .introspection
            .is_none()
    );
    assert!(McpOAuth::from_resource_settings(&c, Some("rdc-project"), None).is_err());
    assert!(
        McpOAuth::from_resource_settings(&c, Some("rdc-project"), Some(&key))?
            .introspection
            .is_some()
    );
    for id in ["browser-client", "rdc-project", "", "invalid client"] {
        assert!(
            McpOAuth::from_resource_settings(&c, Some("rdc-project"), Some(&resource_key_json(id)))
                .is_err()
        );
    }
    for value in ["", "not-json", "{}", &" ".repeat(32_769)] {
        assert!(McpOAuth::from_resource_settings(&c, None, Some(value)).is_err());
    }
    let valid: Value = serde_json::from_str(&key)?;
    for (field, invalid) in [
        ("type", json!("serviceaccount")),
        ("clientId", json!(null)),
        ("keyId", json!("")),
        ("appId", json!("")),
        ("key", json!("not a private key")),
        (
            "key",
            json!("-----BEGIN RSA PRIVATE KEY-----\nYWJj\n-----END RSA PRIVATE KEY-----"),
        ),
    ] {
        let mut document = valid.clone();
        document[field] = invalid;
        assert!(
            McpOAuth::from_resource_settings(&c, None, Some(&document.to_string())).is_err(),
            "invalid {field} was accepted"
        );
    }
    for field in ["type", "clientId", "keyId", "key", "appId"] {
        let mut document = valid.clone();
        document
            .as_object_mut()
            .ok_or("fixture object")?
            .remove(field);
        assert!(
            McpOAuth::from_resource_settings(&c, None, Some(&document.to_string())).is_err(),
            "missing {field} was accepted"
        );
    }
    Ok(())
}

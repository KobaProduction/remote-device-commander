//! External device-loopback HTTP gateway: same service identity and device grants
//! as the RDC management API, never an unauthenticated proxy shortcut.
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use rdc_server_adapters::{
    http::{HttpState, ServiceCredential, router},
    memory::MemoryStore,
};
use rdc_server_application::{
    Capabilities, ConnectionProjection, Inventory, OperatingSystem, PortFuture, RegisteredDevice,
    proxy::{
        ProxyBody, ProxyBodyFuture, ProxyControl, ProxyError, ProxyFuture, ProxyPort,
        ProxyRequestInput, ProxyResponse, ProxyStreamResponse, SingleProxyBody,
    },
    routing::ConnectionLease,
    terminals::CurrentTerminalRoute,
};
use rdc_server_domain::{
    AccessGrant, DeviceRegistration, DeviceUuid, KeyFingerprint, PrincipalRef,
    route::{ConnectionUuid, DeviceBootUuid, ProxySessionUuid, ServerEpochUuid},
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use tower::ServiceExt;
use uuid::Uuid;

const TOKEN: &str = "gateway-service-token-0000000000000000";
const DEVICE: &str = "00000000-0000-0000-0000-000000000001";
const PATH: &str = "/devices/00000000-0000-0000-0000-000000000001/3000/mcp?cursor=7";

struct Route(Option<ConnectionLease>);
impl CurrentTerminalRoute for Route {
    fn current(&self, _: DeviceUuid) -> PortFuture<'_, Option<ConnectionLease>> {
        Box::pin(async move { Ok(self.0) })
    }
}

struct TestSseBody {
    emitted: bool,
}

impl ProxyBody for TestSseBody {
    fn next(&mut self) -> ProxyBodyFuture<'_> {
        Box::pin(async move {
            if std::mem::replace(&mut self.emitted, true) {
                std::future::pending().await
            } else {
                Some(Ok(b"data: ready\n\n".to_vec()))
            }
        })
    }
}

#[derive(Debug)]
struct Forwarded {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

#[derive(Default)]
struct RecordingProxy {
    opens: AtomicUsize,
    requests: AtomicUsize,
    forwarded: Mutex<Option<Forwarded>>,
}

impl ProxyPort for RecordingProxy {
    fn open<'a>(
        &'a self,
        _caller: &'a PrincipalRef,
        _route: ConnectionLease,
        port: u16,
        base_path: &'a str,
    ) -> ProxyFuture<'a, ProxySessionUuid> {
        Box::pin(async move {
            if port != 3000 || base_path != "/" {
                return Err(ProxyError::InvalidInput);
            }
            self.opens.fetch_add(1, Ordering::Relaxed);
            ProxySessionUuid::new(Uuid::from_u128(9)).map_err(|_| ProxyError::Unavailable)
        })
    }

    fn request<'a>(
        &'a self,
        _caller: &'a PrincipalRef,
        _route: ConnectionLease,
        request: ProxyRequestInput,
    ) -> ProxyFuture<'a, ProxyResponse> {
        Box::pin(async move {
            self.requests.fetch_add(1, Ordering::Relaxed);
            *self.forwarded.lock().map_err(|_| ProxyError::Unavailable)? = Some(Forwarded {
                method: request.method,
                path: request.path,
                headers: request.headers,
                body: request.body,
            });
            Ok(ProxyResponse {
                status: 201,
                headers: vec![
                    ("content-type".into(), "application/json".into()),
                    ("mcp-session-id".into(), "local-mcp-session".into()),
                    ("connection".into(), "keep-alive".into()),
                    ("location".into(), "https://untrusted.example/".into()),
                    ("set-cookie".into(), "admin=true".into()),
                    ("cache-control".into(), "public, max-age=3600".into()),
                ],
                body: br#"{"jsonrpc":"2.0","result":{"protocolVersion":"2025-06-18"}}"#.to_vec(),
            })
        })
    }

    fn request_stream<'a>(
        &'a self,
        caller: &'a PrincipalRef,
        route: ConnectionLease,
        request: ProxyRequestInput,
    ) -> ProxyFuture<'a, ProxyStreamResponse> {
        Box::pin(async move {
            if request.path == "/events" {
                self.requests.fetch_add(1, Ordering::Relaxed);
                return Ok(ProxyStreamResponse {
                    status: 200,
                    headers: vec![("content-type".into(), "text/event-stream".into())],
                    body: Box::new(TestSseBody { emitted: false }),
                });
            }
            let result = self.request(caller, route, request).await?;
            Ok(ProxyStreamResponse {
                status: result.status,
                headers: result.headers,
                body: Box::new(SingleProxyBody(Some(result.body))),
            })
        })
    }

    fn close<'a>(
        &'a self,
        _caller: &'a PrincipalRef,
        _route: ConnectionLease,
        _session: ProxySessionUuid,
    ) -> ProxyFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

#[derive(Clone, Copy)]
enum Mode {
    Allowed,
    Denied,
    Offline,
    Disabled,
}

fn app(mode: Mode) -> Result<(axum::Router, Arc<RecordingProxy>), Box<dyn std::error::Error>> {
    let caller = PrincipalRef::new("issuer".into(), "alice".into())?;
    let store = Arc::new(MemoryStore::default());
    let device = DeviceUuid::new(Uuid::from_u128(1))?;
    let key = KeyFingerprint::new([1; 32]);
    let mut registration = DeviceRegistration::pending(device, "private-device-name".into(), key)?;
    registration.approve(key)?;
    store
        .insert(
            RegisteredDevice {
                registration,
                os: OperatingSystem::Linux,
                architecture: "x86_64".into(),
            },
            AccessGrant::new(
                if matches!(mode, Mode::Denied) {
                    PrincipalRef::new("issuer".into(), "other".into())?
                } else {
                    caller.clone()
                },
                device,
            ),
            ConnectionProjection {
                online: !matches!(mode, Mode::Offline),
                last_seen_unix_ms: Some(5),
                generation: Some(1),
                capabilities: Capabilities {
                    terminal: false,
                    files: false,
                    http_proxy: !matches!(mode, Mode::Disabled),
                },
            },
        )
        .map_err(|e| format!("{e:?}"))?;
    let inventory = Arc::new(Inventory::new(store.clone(), store.clone(), store));
    let lease = ConnectionLease {
        device_uuid: device,
        boot_uuid: DeviceBootUuid::new(Uuid::from_u128(2))?,
        connection_uuid: ConnectionUuid::new(Uuid::from_u128(3))?,
        server_epoch_uuid: ServerEpochUuid::new(Uuid::from_u128(4))?,
        generation: 1,
    };
    let recorder = Arc::new(RecordingProxy::default());
    let proxy = Arc::new(ProxyControl::new(
        inventory.clone(),
        Arc::new(Route(Some(lease))),
        recorder.clone(),
    ));
    let state = HttpState::new(
        inventory,
        Some(ServiceCredential::new(TOKEN.into(), caller)?),
    )
    .with_proxy(proxy);
    Ok((router(state).0, recorder))
}

async fn call(
    app: axum::Router,
    authenticated: bool,
    path: &str,
    body: &[u8],
) -> Result<axum::response::Response, Box<dyn std::error::Error>> {
    let mut request = Request::builder()
        .uri(path)
        .method("POST")
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", "2025-06-18")
        .header("mcp-session-id", "remote-mcp-session")
        .header("connection", "close");
    if authenticated {
        request = request.header("authorization", format!("Bearer {TOKEN}"));
    }
    Ok(app
        .oneshot(request.body(Body::from(body.to_vec()))?)
        .await?)
}

#[tokio::test]
async fn gateway_requires_existing_auth_and_device_grant_before_proxy_io()
-> Result<(), Box<dyn std::error::Error>> {
    for (mode, token, expected) in [
        (Mode::Allowed, false, StatusCode::UNAUTHORIZED),
        (Mode::Denied, true, StatusCode::NOT_FOUND),
        (Mode::Offline, true, StatusCode::SERVICE_UNAVAILABLE),
        (Mode::Disabled, true, StatusCode::CONFLICT),
    ] {
        let (router, proxy) = app(mode)?;
        let response = call(router, token, PATH, b"{}").await?;
        assert_eq!(response.status(), expected);
        assert_eq!(proxy.opens.load(Ordering::Relaxed), 0);
        assert_eq!(proxy.requests.load(Ordering::Relaxed), 0);
        let text = String::from_utf8(response.into_body().collect().await?.to_bytes().to_vec())?;
        assert!(!text.contains("private-device-name"));
    }
    Ok(())
}

#[tokio::test]
async fn gateway_preserves_mcp_post_bytes_and_safe_headers_without_forwarding_rdc_token()
-> Result<(), Box<dyn std::error::Error>> {
    let (router, proxy) = app(Mode::Allowed)?;
    let body = br#"{"jsonrpc":"2.0","method":"initialize","id":1}"#;
    let response = call(router, true, PATH, body).await?;
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("application/json")
    );
    assert_eq!(
        response
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok()),
        Some("local-mcp-session")
    );
    assert!(response.headers().get("connection").is_none());
    assert!(response.headers().get("location").is_none());
    assert!(response.headers().get("set-cookie").is_none());
    assert_eq!(
        response
            .headers()
            .get("cache-control")
            .and_then(|h| h.to_str().ok()),
        Some("private, no-store")
    );
    assert_eq!(
        response.into_body().collect().await?.to_bytes().as_ref(),
        br#"{"jsonrpc":"2.0","result":{"protocolVersion":"2025-06-18"}}"#,
    );
    let forwarded = proxy.forwarded.lock().map_err(|_| "poisoned recording")?;
    let forwarded = forwarded.as_ref().ok_or("missing forwarded request")?;
    assert_eq!(forwarded.method, "POST");
    assert_eq!(forwarded.path, "/mcp?cursor=7");
    assert_eq!(forwarded.body, body);
    assert!(
        forwarded
            .headers
            .iter()
            .any(|(k, v)| k == "mcp-session-id" && v == "remote-mcp-session")
    );
    assert!(
        forwarded
            .headers
            .iter()
            .any(|(k, v)| k == "mcp-protocol-version" && v == "2025-06-18")
    );
    assert!(
        !forwarded
            .headers
            .iter()
            .any(|(k, _)| k == "authorization" || k == "connection" || k == "host")
    );
    assert_eq!(proxy.opens.load(Ordering::Relaxed), 1);
    assert_eq!(proxy.requests.load(Ordering::Relaxed), 1);
    Ok(())
}

#[tokio::test]
async fn gateway_rejects_oversized_body_and_disallowed_method_before_proxy_io()
-> Result<(), Box<dyn std::error::Error>> {
    let (router, proxy) = app(Mode::Allowed)?;
    let large_body = vec![b'x'; 65_537];
    let response = call(router, true, PATH, &large_body).await?;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(proxy.opens.load(Ordering::Relaxed), 0);
    assert_eq!(proxy.requests.load(Ordering::Relaxed), 0);

    let (router, proxy) = app(Mode::Allowed)?;
    let response = router
        .oneshot(
            Request::builder()
                .uri(PATH)
                .method("TRACE")
                .header("authorization", format!("Bearer {TOKEN}"))
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(proxy.opens.load(Ordering::Relaxed), 0);
    assert_eq!(proxy.requests.load(Ordering::Relaxed), 0);
    Ok(())
}

#[tokio::test]
async fn old_http_first_route_is_not_registered() -> Result<(), Box<dyn std::error::Error>> {
    for path in [
        format!("/devices/{DEVICE}/http/3000"),
        format!("/devices/{DEVICE}/http/3000/mcp"),
        format!("/devices/{DEVICE}/http/3000/api/health"),
    ] {
        let (router, proxy) = app(Mode::Allowed)?;
        let response = call(router, true, &path, b"{}").await?;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        assert_eq!(proxy.opens.load(Ordering::Relaxed), 0);
        assert_eq!(proxy.requests.load(Ordering::Relaxed), 0);
    }
    Ok(())
}

#[tokio::test]
async fn gateway_rejects_overlong_path_before_registering_device_proxy()
-> Result<(), Box<dyn std::error::Error>> {
    let (router, proxy) = app(Mode::Allowed)?;
    let long_path = format!("/devices/{DEVICE}/3000/http/{}", "x".repeat(4_200));
    let response = call(router, true, &long_path, b"{}").await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(proxy.opens.load(Ordering::Relaxed), 0);
    assert_eq!(proxy.requests.load(Ordering::Relaxed), 0);
    Ok(())
}

#[tokio::test]
async fn gateway_routes_mcp_get_and_delete_over_the_same_http_interface()
-> Result<(), Box<dyn std::error::Error>> {
    for method in ["GET", "DELETE"] {
        let (router, proxy) = app(Mode::Allowed)?;
        let response = router
            .oneshot(
                Request::builder()
                    .uri(PATH)
                    .method(method)
                    .header("authorization", format!("Bearer {TOKEN}"))
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::CREATED, "{method}");
        let request = proxy.forwarded.lock().map_err(|_| "poisoned recording")?;
        assert_eq!(request.as_ref().ok_or("missing forward")?.method, method);
        assert_eq!(proxy.requests.load(Ordering::Relaxed), 1);
    }
    Ok(())
}

#[tokio::test]
async fn symmetric_http_path_forwards_selected_relative_path_and_query()
-> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        (format!("/devices/{DEVICE}/3000/http"), "/"),
        (
            format!("/devices/{DEVICE}/3000/http/api/health?limit=7"),
            "/api/health?limit=7",
        ),
    ];
    for (url, expected) in cases {
        let (router, proxy) = app(Mode::Allowed)?;
        let response = call(router, true, &url, b"{}").await?;
        assert_eq!(response.status(), StatusCode::CREATED, "{url}");
        let captured = proxy.forwarded.lock().map_err(|_| "poisoned recording")?;
        assert_eq!(captured.as_ref().ok_or("missing forward")?.path, expected);
        assert_eq!(proxy.opens.load(Ordering::Relaxed), 1);
    }
    Ok(())
}

#[tokio::test]
async fn downstream_basic_or_bearer_is_explicit_and_never_uses_the_rdc_token()
-> Result<(), Box<dyn std::error::Error>> {
    for upstream in ["Basic dXNlcjpwYXNzd29yZA==", "Bearer downstream-only-token"] {
        let (router, proxy) = app(Mode::Allowed)?;
        let response = router
            .oneshot(
                Request::builder()
                    .uri(format!("/devices/{DEVICE}/3000/http/api/health"))
                    .method("GET")
                    .header("authorization", format!("Bearer {TOKEN}"))
                    .header("x-rdc-upstream-authorization", upstream)
                    .header("x-rdc-upstream-header-x-api-key", "device-local-key")
                    .header("mcp-method", "tools/call")
                    .header("mcp-name", "read_file")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::CREATED);
        let forwarded = proxy.forwarded.lock().map_err(|_| "poisoned recording")?;
        let forwarded = forwarded.as_ref().ok_or("no proxy request")?;
        assert!(
            forwarded
                .headers
                .iter()
                .any(|(name, value)| name == "authorization" && value == upstream)
        );
        assert!(
            forwarded
                .headers
                .iter()
                .any(|(name, value)| name == "x-api-key" && value == "device-local-key")
        );
        assert!(
            forwarded
                .headers
                .iter()
                .any(|(name, value)| name == "mcp-method" && value == "tools/call")
        );
        assert!(
            forwarded
                .headers
                .iter()
                .any(|(name, value)| name == "mcp-name" && value == "read_file")
        );
        assert!(!forwarded
            .headers
            .iter()
            .any(|(name, value)| name == "authorization" && value == &format!("Bearer {TOKEN}")));
    }
    Ok(())
}

#[tokio::test]
async fn invalid_downstream_credentials_or_dangerous_header_cannot_open_proxy()
-> Result<(), Box<dyn std::error::Error>> {
    for (name, value) in [
        (
            "x-rdc-upstream-authorization",
            "Digest should-not-be-forwarded",
        ),
        ("x-rdc-upstream-authorization", "Basic not-base64!"),
        (
            "x-rdc-upstream-authorization",
            concat!("Bearer ", "gateway-service-token-0000000000000000"),
        ),
        ("x-rdc-upstream-header-connection", "close"),
        ("x-rdc-upstream-header-host", "external.example"),
        ("x-rdc-upstream-header-authorization", "Bearer shortcut"),
    ] {
        let (router, proxy) = app(Mode::Allowed)?;
        let response = router
            .oneshot(
                Request::builder()
                    .uri(PATH)
                    .method("POST")
                    .header("authorization", format!("Bearer {TOKEN}"))
                    .header(name, value)
                    .body(Body::from("{}"))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{name}");
        assert_eq!(proxy.opens.load(Ordering::Relaxed), 0);
        assert_eq!(proxy.requests.load(Ordering::Relaxed), 0);
    }
    Ok(())
}

#[tokio::test]
async fn external_http_sse_delivers_first_event_without_waiting_for_completion()
-> Result<(), Box<dyn std::error::Error>> {
    let (router, proxy) = app(Mode::Allowed)?;
    let request = Request::builder()
        .uri(format!("/devices/{DEVICE}/3000/http/events"))
        .method("GET")
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("accept", "text/event-stream")
        .body(Body::empty())?;
    let response =
        tokio::time::timeout(std::time::Duration::from_secs(2), router.oneshot(request)).await??;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|h| h.to_str().ok()),
        Some("text/event-stream"),
    );
    let mut body = response.into_body();
    let first = tokio::time::timeout(std::time::Duration::from_secs(2), body.frame())
        .await?
        .ok_or("stream ended before first SSE event")??;
    assert_eq!(
        first.into_data().map_err(|_| "non-data frame")?,
        "data: ready\n\n"
    );
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(40), body.frame())
            .await
            .is_err(),
        "test upstream should remain open after first SSE event",
    );
    assert_eq!(proxy.opens.load(Ordering::Relaxed), 1);
    assert_eq!(proxy.requests.load(Ordering::Relaxed), 1);
    Ok(())
}

#[tokio::test]
async fn gateway_rejects_invalid_port_and_device_before_proxy_io()
-> Result<(), Box<dyn std::error::Error>> {
    for path in [
        "/devices/00000000-0000-0000-0000-000000000001/0/mcp",
        "/devices/00000000-0000-0000-0000-000000000001/65536/mcp",
        "/devices/not-a-uuid/3000/mcp",
    ] {
        let (router, proxy) = app(Mode::Allowed)?;
        let response = call(router, true, path, b"{}").await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(proxy.opens.load(Ordering::Relaxed), 0);
        assert_eq!(proxy.requests.load(Ordering::Relaxed), 0);
    }
    assert_eq!(DEVICE.parse::<Uuid>()?, Uuid::from_u128(1));
    Ok(())
}

//! Authorized terminal inventory HTTP contract with a fake device transport.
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
    routing::ConnectionLease,
    terminals::{
        CurrentTerminalRoute, TerminalFuture, TerminalQueries, TerminalReader, TerminalSession,
        TerminalState,
    },
};
use rdc_server_domain::{
    AccessGrant, DeviceRegistration, DeviceUuid, KeyFingerprint, PrincipalRef,
    route::{ConnectionUuid, DeviceBootUuid, ServerEpochUuid, TerminalSessionUuid},
};
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tower::ServiceExt;
use uuid::Uuid;

const TOKEN: &str = "terminal-api-test-token-0000000000000000";
struct TestRoute(Option<ConnectionLease>);
impl CurrentTerminalRoute for TestRoute {
    fn current(&self, _: DeviceUuid) -> PortFuture<'_, Option<ConnectionLease>> {
        Box::pin(async move { Ok(self.0) })
    }
}
struct TestReader(AtomicUsize);
impl TerminalReader for TestReader {
    fn list(&self, _: ConnectionLease) -> TerminalFuture<'_, Vec<TerminalSession>> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Box::pin(async {
            Ok(vec![TerminalSession {
                terminal_session_uuid: TerminalSessionUuid::new(Uuid::from_u128(8))
                    .map_err(|_| rdc_server_application::terminals::TerminalError::Unavailable)?,
                os_pid: 42,
                state: TerminalState::Exited,
                retained_base: 0,
                output_end: 11,
                exit_code: Some(0),
                input_sequence: None,
                output_complete: None,
            }])
        })
    }
}
#[derive(Clone, Copy)]
enum ConfigMode {
    Allowed,
    Denied,
    Offline,
    Disabled,
    MissingRoute,
}
fn app(mode: ConfigMode) -> Result<(axum::Router, Arc<TestReader>), Box<dyn std::error::Error>> {
    let grant = !matches!(mode, ConfigMode::Denied);
    let online = !matches!(mode, ConfigMode::Offline);
    let terminal = !matches!(mode, ConfigMode::Disabled);
    let route_exists = !matches!(mode, ConfigMode::MissingRoute);
    let caller = PrincipalRef::new("issuer".into(), "alice".into())?;
    let store = Arc::new(MemoryStore::default());
    let device = DeviceUuid::new(Uuid::from_u128(1))?;
    let key = KeyFingerprint::new([1; 32]);
    let mut registration = DeviceRegistration::pending(device, "secret device label".into(), key)?;
    registration.approve(key)?;
    store
        .insert(
            RegisteredDevice {
                registration,
                os: OperatingSystem::Linux,
                architecture: "x86_64".into(),
            },
            AccessGrant::new(
                if grant {
                    caller.clone()
                } else {
                    PrincipalRef::new("issuer".into(), "other".into())?
                },
                device,
            ),
            ConnectionProjection {
                online,
                last_seen_unix_ms: Some(5),
                generation: Some(1),
                capabilities: Capabilities {
                    terminal,
                    files: false,
                    http_proxy: false,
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
    let reader = Arc::new(TestReader(AtomicUsize::new(0)));
    let query = Arc::new(TerminalQueries::new(
        inventory.clone(),
        Arc::new(TestRoute(route_exists.then_some(lease))),
        reader.clone(),
    ));
    let state = HttpState::new(
        inventory,
        Some(ServiceCredential::new(TOKEN.into(), caller)?),
    )
    .with_terminals(query);
    Ok((router(state).0, reader))
}
async fn call(
    router: axum::Router,
    path: &str,
    authorized: bool,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut request = Request::builder().uri(path).method("GET");
    if authorized {
        request = request.header("authorization", format!("Bearer {TOKEN}"));
    }
    let response = router.oneshot(request.body(Body::empty())?).await?;
    let status = response.status();
    let body = response.into_body().collect().await?.to_bytes();
    Ok((status, serde_json::from_slice(&body)?))
}
const PATH: &str = "/api/v1/devices/00000000-0000-0000-0000-000000000001/terminals";

#[tokio::test]
async fn terminal_list_requires_service_auth_and_device_grant()
-> Result<(), Box<dyn std::error::Error>> {
    let (router, reader) = app(ConfigMode::Allowed)?;
    let (status, body) = call(router, PATH, false).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "UNAUTHENTICATED");
    assert_eq!(reader.0.load(Ordering::Relaxed), 0);

    let (router, reader) = app(ConfigMode::Denied)?;
    let (status, body) = call(router, PATH, true).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], "NOT_FOUND");
    assert!(!body.to_string().contains("secret device label"));
    assert_eq!(reader.0.load(Ordering::Relaxed), 0);
    Ok(())
}
#[tokio::test]
async fn terminal_list_rejects_offline_disabled_and_missing_routes()
-> Result<(), Box<dyn std::error::Error>> {
    for (mode, expected) in [
        (ConfigMode::Offline, StatusCode::SERVICE_UNAVAILABLE),
        (ConfigMode::Disabled, StatusCode::CONFLICT),
        (ConfigMode::MissingRoute, StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let (router, reader) = app(mode)?;
        let (status, _) = call(router, PATH, true).await?;
        assert_eq!(status, expected);
        assert_eq!(reader.0.load(Ordering::Relaxed), 0);
    }
    Ok(())
}
#[tokio::test]
async fn terminal_list_returns_lossless_session_fields() -> Result<(), Box<dyn std::error::Error>> {
    let (router, reader) = app(ConfigMode::Allowed)?;
    let (status, body) = call(router, PATH, true).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["items"][0]["terminal_session_uuid"],
        Uuid::from_u128(8).to_string()
    );
    assert_eq!(body["items"][0]["os_pid"], "42");
    assert_eq!(body["items"][0]["retained_base"], "0");
    assert_eq!(body["items"][0]["output_end"], "11");
    assert_eq!(body["items"][0]["state"], "exited");
    assert_eq!(body["items"][0]["exit_code"], 0);
    assert_eq!(reader.0.load(Ordering::Relaxed), 1);
    Ok(())
}

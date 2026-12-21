//! One MCP service, two independently verified synthetic callers, no live devices.
use super::*;
use crate::{
    device_gateway::DeviceCommandGateway, device_transport::DataChannelAdmissions,
    file_gateway::DataDownloadGateway, live_routes::LiveRoutes, memory::MemoryStore,
    proxy_gateway::ProxyGateway,
};
use http_body_util::BodyExt;
use rdc_server_application::{
    Capabilities, ConnectionProjection, OperatingSystem, RegisteredDevice,
};
use rdc_server_domain::{AccessGrant, DeviceRegistration, KeyFingerprint, route::ServerEpochUuid};
use serde_json::Value;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Fixture = (Router, [Arc<ServiceCredential>; 2]);

const TOKEN_A: &str = "rdc-fixture-account-a-000000000000000000";
const TOKEN_B: &str = "rdc-fixture-account-b-000000000000000000";
const DEVICE_A: &str = "00000000-0000-0000-0000-000000000001";
const DEVICE_B: &str = "00000000-0000-0000-0000-000000000002";

async fn fixture_auth(
    State(credentials): State<[Arc<ServiceCredential>; 2]>,
    mut request: Request<Body>,
    next: Next,
) -> Result<Response, StatusCode> {
    let principal = credentials
        .iter()
        .find_map(|value| value.verify(request.headers()))
        .ok_or(StatusCode::UNAUTHORIZED)?;
    request.extensions_mut().insert(McpCaller(principal));
    Ok(next.run(request).await)
}

fn fixture() -> Result<Fixture, Box<dyn std::error::Error>> {
    fixture_with_config(StreamableHttpServerConfig::default())
}

pub(super) fn fixture_with_config(
    config: StreamableHttpServerConfig,
) -> Result<Fixture, Box<dyn std::error::Error>> {
    fixture_with_issuer(config, "https://issuer.example")
}

pub(super) fn fixture_with_issuer(
    config: StreamableHttpServerConfig,
    issuer: &str,
) -> Result<Fixture, Box<dyn std::error::Error>> {
    fixture_with_access(config, issuer, None)
}

fn fixture_with_access(
    config: StreamableHttpServerConfig,
    issuer: &str,
    access: Option<Arc<dyn rdc_server_application::AccessGrantRepository>>,
) -> Result<Fixture, Box<dyn std::error::Error>> {
    let store = Arc::new(MemoryStore::default());
    let a = PrincipalRef::new(issuer.into(), "account-a".into())?;
    let b = PrincipalRef::new(issuer.into(), "account-b".into())?;
    for (uuid, principal, label) in [(DEVICE_A, &a, "A"), (DEVICE_B, &b, "B")] {
        let device = DeviceUuid::new(Uuid::parse_str(uuid)?)?;
        let key = KeyFingerprint::new([1; 32]);
        let mut registration = DeviceRegistration::pending(device, label.into(), key)?;
        registration.approve(key)?;
        store
            .insert(
                RegisteredDevice {
                    registration,
                    os: OperatingSystem::Linux,
                    architecture: "x86_64".into(),
                },
                AccessGrant::new(principal.clone(), device),
                ConnectionProjection {
                    online: access.is_some(),
                    last_seen_unix_ms: None,
                    generation: None,
                    capabilities: Capabilities {
                        terminal: false,
                        files: false,
                        http_proxy: false,
                    },
                },
            )
            .map_err(|error| format!("{error:?}"))?;
    }
    let access = access.unwrap_or_else(|| store.clone());
    let inventory = Arc::new(Inventory::new(store.clone(), access.clone(), store.clone()));
    let routes = Arc::new(LiveRoutes::new(
        ServerEpochUuid::new(Uuid::new_v4())?,
        store.clone(),
    ));
    let commands = Arc::new(DeviceCommandGateway::new(routes.clone()));
    let terminals = Arc::new(TerminalControl::new(
        inventory.clone(),
        routes.clone(),
        commands.clone(),
    ));
    let files = Arc::new(FileControl::new(
        inventory.clone(),
        routes.clone(),
        Arc::new(DataDownloadGateway::new(
            commands.clone(),
            Arc::new(DataChannelAdmissions::default()),
            access.clone(),
        )),
    ));
    let proxy = Arc::new(ProxyControl::new(
        inventory.clone(),
        routes,
        Arc::new(ProxyGateway::new(
            commands,
            Arc::new(DataChannelAdmissions::default()),
            access,
        )),
    ));
    let credentials = [
        Arc::new(ServiceCredential::new(TOKEN_A.into(), a)?),
        Arc::new(ServiceCredential::new(TOKEN_B.into(), b)?),
    ];
    let tools = McpTools {
        inventory,
        terminals,
        files,
        proxy,
        metrics: crate::telemetry::OperationMetrics::from_global(),
        activity: None,
    };
    Ok((configured_tool_routes(tools, config), credentials))
}

async fn call(
    app: Router,
    token: Option<&str>,
    name: &str,
    arguments: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut request = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("Host", "127.0.0.1:19040")
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", "2025-11-25");
    if let Some(token) = token {
        request = request.header("Authorization", format!("Bearer {token}"));
    }
    // No HTTP header or JSON identity claim can override the verified principal.
    request = request.header("x-user-id", "account-a");
    let payload = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":name,"arguments":arguments}});
    let response = app
        .oneshot(request.body(Body::from(payload.to_string()))?)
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
async fn guidance_is_browser_written_and_scoped_to_the_verified_caller() -> TestResult {
    use crate::{
        browser_http::BrowserAccess,
        browser_sessions::BrowserSessions,
        http::{self, HttpState},
        live_routes::SystemClock,
        persistence::SeaRegistry,
    };
    let temp = tempfile::tempdir()?;
    let url = format!(
        "sqlite://{}?mode=rwc",
        temp.path().join("prefs.db").display()
    );
    let store = Arc::new(
        SeaRegistry::connect_with_key(&url, &"a".repeat(64))
            .await
            .map_err(|e| format!("{e:?}"))?,
    );
    let account = PrincipalRef::new("https://issuer.example".into(), "account-a".into())?;
    let sessions = Arc::new(BrowserSessions::new(Arc::new(SystemClock::default()), 4));
    let created = sessions
        .create(account, None, u64::MAX)
        .map_err(|e| format!("{e:?}"))?;
    let browser = Arc::new(BrowserAccess::new(sessions, "https://rdc.example".into()));
    let registry = Arc::new(MemoryStore::default());
    let inventory = Arc::new(Inventory::new(registry.clone(), registry.clone(), registry));
    let (routes, credentials) = fixture()?;
    let app = http::with_guidance(
        http::router(HttpState::new(inventory, None).with_browser(browser))
            .0
            .merge(routes.layer(middleware::from_fn_with_state(credentials, fixture_auth))),
        Some(store),
    );
    let request = || {
        Request::builder()
            .uri("/api/v1/guidance")
            .header(
                "Cookie",
                format!("__Host-rdc_session={}", created.cookie_value),
            )
            .header("Origin", "https://rdc.example")
            .header("Content-Type", "application/json")
    };
    for (revision, csrf, expected) in [
        (0, "invalid", 403),
        (0, created.view.csrf_token.as_str(), 200),
        (0, created.view.csrf_token.as_str(), 409),
        (1, created.view.csrf_token.as_str(), 200),
    ] {
        let payload = json!({"revision":revision,"entries":[{"tool":"","text":"private preference","enabled":true}]});
        let response = app
            .clone()
            .oneshot(
                request()
                    .method("PUT")
                    .header("x-rdc-csrf", csrf)
                    .body(Body::from(payload.to_string()))?,
            )
            .await?;
        assert_eq!(response.status().as_u16(), expected);
    }
    let response = app.clone().oneshot(request().body(Body::empty())?).await?;
    assert_eq!(response.headers()["cache-control"], "no-store");
    let profile: Value = serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
    assert_eq!(profile["user"]["revision"], 2);
    for token in [TOKEN_A, TOKEN_B] {
        let (_, reply) = call(app.clone(), Some(token), "read_skill_first", json!({})).await?;
        let text = reply["result"]["content"][0]["text"]
            .as_str()
            .ok_or("missing guidance")?;
        assert!(text.contains("docs/installation.md"));
        assert_eq!(text.contains("private preference"), token == TOKEN_A);
    }
    Ok(())
}

#[tokio::test]
async fn each_request_sees_only_its_verified_callers_granted_devices() -> TestResult {
    let (routes, credentials) = fixture()?;
    let app = routes.layer(middleware::from_fn_with_state(credentials, fixture_auth));
    for (token, device) in [
        (TOKEN_A, DEVICE_A),
        (TOKEN_B, DEVICE_B),
        (TOKEN_A, DEVICE_A),
    ] {
        let (status, response) = call(app.clone(), Some(token), "list_devices", json!({})).await?;
        assert_eq!(status, StatusCode::OK);
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .ok_or("missing MCP inventory")?;
        let inventory: Value = serde_json::from_str(text)?;
        let devices = inventory["devices"].as_array().ok_or("missing devices")?;
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0]["device_id"], device);
        assert_eq!(devices[0]["online"], false);
    }
    let (status, offline) = call(
        app.clone(),
        Some(TOKEN_A),
        "start_process",
        json!({"device_id":DEVICE_A,"command":"must-not-run-offline"}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(offline["result"]["isError"], true);
    assert_eq!(
        offline["result"]["content"][0]["text"],
        "DEVICE_UNAVAILABLE"
    );
    assert_eq!(
        call(app, None, "list_devices", json!({})).await?.0,
        StatusCode::UNAUTHORIZED
    );
    Ok(())
}

#[tokio::test]
async fn every_device_tool_rejects_another_accounts_device() -> TestResult {
    let (routes, credentials) = fixture()?;
    let app = routes.layer(middleware::from_fn_with_state(credentials, fixture_auth));
    assert_device_denied(app, TOKEN_B, "NOT_FOUND").await
}

#[tokio::test]
async fn disabled_control_survives_reopen_and_blocks_every_device_tool() -> TestResult {
    use crate::persistence::SeaRegistry;
    use rdc_server_application::{AccessGrantRepository, registry::RegistryStore};
    let temp = tempfile::tempdir()?;
    let url = format!(
        "sqlite://{}?mode=rwc",
        temp.path().join("control.db").display()
    );
    let open = async || {
        SeaRegistry::connect_with_key(&url, &"a".repeat(64))
            .await
            .map_err(|e| format!("{e:?}"))
    };
    let store = open().await?;
    let issuer = "https://issuer.example";
    let owner = PrincipalRef::new(issuer.into(), "account-a".into())?;
    let device = DeviceUuid::new(Uuid::parse_str(DEVICE_A)?)?;
    let key = KeyFingerprint::new([1; 32]);
    let mut registration = DeviceRegistration::pending(device, "A".into(), key)?;
    registration.approve(key)?;
    let record = RegisteredDevice {
        registration,
        os: OperatingSystem::Linux,
        architecture: "x86_64".into(),
    };
    let mapped = |e| format!("{e:?}");
    assert!(
        store
            .insert_paired(&record, [1; 32], &owner)
            .await
            .map_err(mapped)?
    );
    let initial = store
        .active_incarnation(&owner, device)
        .await
        .map_err(mapped)?
        .ok_or("missing grant")?;
    store
        .set_control(&owner, device, false)
        .await
        .map_err(mapped)?;
    drop(store);
    let store = Arc::new(open().await?);
    assert_eq!(
        store
            .active_incarnation(&owner, device)
            .await
            .map_err(mapped)?,
        None
    );
    let (routes, credentials) = fixture_with_access(
        StreamableHttpServerConfig::default(),
        issuer,
        Some(store.clone()),
    )?;
    let app = routes.layer(middleware::from_fn_with_state(credentials, fixture_auth));
    let (_, response) = call(app.clone(), Some(TOKEN_A), "list_devices", json!({})).await?;
    let inventory: Value = serde_json::from_str(
        response["result"]["content"][0]["text"]
            .as_str()
            .ok_or("missing list")?,
    )?;
    let item = &inventory["devices"][0];
    assert_eq!(item["online"], true);
    assert_eq!(item["control_enabled"], false);
    assert_eq!(item["control_message"], CONTROL_DISABLED);
    assert_device_denied(app, TOKEN_A, CONTROL_DISABLED).await?;
    store
        .set_control(&owner, device, true)
        .await
        .map_err(mapped)?;
    let current = store
        .active_incarnation(&owner, device)
        .await
        .map_err(mapped)?
        .ok_or("missing grant")?;
    assert_ne!(current, initial);
    Ok(())
}

async fn assert_device_denied(app: Router, token: &str, expected: &str) -> TestResult {
    let session = "00000000-0000-0000-0000-000000000003";
    let calls = [
        (
            "start_process",
            json!({"device_id":DEVICE_A,"command":"must-not-run"}),
        ),
        (
            "read_process_output",
            json!({"device_id":DEVICE_A,"sid":session}),
        ),
        (
            "force_terminate",
            json!({"device_id":DEVICE_A,"sid":session}),
        ),
        (
            "interact_with_process",
            json!({"device_id":DEVICE_A,"sid":session,"input":"must-not-run\n"}),
        ),
        ("list_sessions", json!({"device_id":DEVICE_A})),
        (
            "download_file",
            json!({"device_id":DEVICE_A,"path":"fixture.txt"}),
        ),
        (
            "upload_file",
            json!({"device_id":DEVICE_A,"path":"fixture.txt","data_base64":"Zml4dHVyZQ=="}),
        ),
        ("proxy_open", json!({"device_id":DEVICE_A,"port":8080})),
        (
            "proxy_request",
            json!({"device_id":DEVICE_A,"proxy_session_uuid":session,"method":"GET","path":"/"}),
        ),
        (
            "proxy_close",
            json!({"device_id":DEVICE_A,"proxy_session_uuid":session}),
        ),
    ];
    for (name, arguments) in calls {
        let (status, denied) = call(app.clone(), Some(token), name, arguments).await?;
        assert_eq!(status, StatusCode::OK, "{name}");
        assert_eq!(denied["result"]["isError"], true, "{name}");
        assert_eq!(denied["result"]["content"][0]["text"], expected, "{name}");
    }
    Ok(())
}

#[tokio::test]
async fn missing_verified_context_never_falls_back_to_a_service_principal() -> TestResult {
    let (routes, _) = fixture()?;
    let (_, response) = call(routes, None, "list_devices", json!({})).await?;
    assert!(
        response.get("error").is_some(),
        "unverified request must not execute a tool"
    );
    Ok(())
}

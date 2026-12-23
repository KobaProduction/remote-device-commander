//! Real MCP Streamable HTTP routing and authorization, without any device side effects.
use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use rdc_server_adapters::{
    device_gateway::DeviceCommandGateway, device_transport::DataChannelAdmissions,
    file_gateway::DataDownloadGateway, http::ServiceCredential, live_routes::LiveRoutes, mcp,
    memory::MemoryStore, proxy_gateway::ProxyGateway,
};
use rdc_server_application::{
    Inventory, activity::ActivityRepository, control::TerminalControl, files::FileControl,
    proxy::ProxyControl,
};
use rdc_server_domain::{PrincipalRef, route::ServerEpochUuid};
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

const TOKEN: &str = "rdc-e2e-test-token-0000000000000000000";

fn app() -> Result<Router, Box<dyn std::error::Error>> {
    app_with_activity(None)
}

fn app_with_activity(
    activity: Option<Arc<dyn ActivityRepository>>,
) -> Result<Router, Box<dyn std::error::Error>> {
    let store = Arc::new(MemoryStore::default());
    let inventory = Arc::new(Inventory::new(store.clone(), store.clone(), store.clone()));
    let routes = Arc::new(LiveRoutes::new(
        ServerEpochUuid::new(Uuid::new_v4())?,
        store.clone(),
    ));
    let commands = Arc::new(DeviceCommandGateway::new(routes.clone()));
    let terminal = Arc::new(TerminalControl::new(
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
            store.clone(),
        )),
    ));
    let proxy = Arc::new(ProxyControl::new(
        inventory.clone(),
        routes,
        Arc::new(ProxyGateway::new(
            commands,
            Arc::new(DataChannelAdmissions::default()),
            store,
        )),
    ));
    let credential = Arc::new(ServiceCredential::new(
        TOKEN.into(),
        PrincipalRef::new("test-issuer".into(), "test-subject".into())?,
    )?);
    Ok(mcp::mount(
        Router::new(),
        inventory,
        terminal,
        files,
        proxy,
        credential,
        activity,
    ))
}

async fn invoke(
    app: Router,
    payload: Value,
    bearer: bool,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut req = Request::builder()
        .uri("/mcp")
        .method("POST")
        .header("Host", "127.0.0.1:19040")
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", "2025-11-25");
    if bearer {
        req = req.header("Authorization", format!("Bearer {TOKEN}"));
    }
    let response = app
        .oneshot(req.body(Body::from(payload.to_string()))?)
        .await?;
    let status = response.status();
    let content = response.into_body().collect().await?.to_bytes();
    let body: Value = if content.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&content).map_err(|error| {
            format!(
                "unexpected MCP status={status}, body={:?}, decode={error}",
                String::from_utf8_lossy(&content)
            )
        })?
    };
    Ok((status, body))
}
#[tokio::test]
async fn initialize_requires_auth_and_enables_mcp_tools() -> Result<(), Box<dyn std::error::Error>>
{
    let message = json!({
        "jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{
            "protocolVersion":"2025-11-25",
            "capabilities":{},
            "clientInfo":{"name":"rdc-tests","version":"1"}
        }
    });
    let (status, _) = invoke(app()?, message.clone(), false).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, result) = invoke(app()?, message, true).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["result"]["capabilities"]["tools"], json!({}));
    assert!(
        result["result"]["instructions"]
            .as_str()
            .is_some_and(|s| s.contains("read_skill_first"))
    );
    for (name, args, expected) in [
        ("read_skill_first", json!({}), "docs/installation.md"),
        ("get_help", json!({"tool":"create_terminal"}), "device_id"),
        ("get_help", json!({"tool":"fake_tool"}), "INVALID_ARGUMENT"),
    ] {
        let (_, reply) = invoke(
            app()?,
            json!({"jsonrpc":"2.0","id":7,"method":"tools/call",
            "params":{"name":name,"arguments":args}}),
            true,
        )
        .await?;
        assert!(
            reply["result"]["content"][0]["text"]
                .as_str()
                .is_some_and(|s| s.contains(expected)),
            "{reply}"
        );
    }
    Ok(())
}
#[tokio::test]
async fn tool_discovery_and_denial_are_real_mcp_messages() -> Result<(), Box<dyn std::error::Error>>
{
    let (status, result) = invoke(
        app()?,
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}),
        true,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let tools = result["result"]["tools"]
        .as_array()
        .ok_or("missing tools")?;
    let names: Vec<_> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert_eq!(names.len(), 14, "keep the console-first surface small");
    for required in [
        "list_devices",
        "create_terminal",
        "read_process_output",
        "interact_with_process",
        "list_sessions",
        "force_terminate",
        "download_file",
        "upload_file",
        "proxy_open",
        "proxy_request",
        "proxy_close",
        "get_usage_stats",
        "read_skill_first",
        "get_help",
    ] {
        assert!(names.contains(&required), "{required} is missing");
    }
    let (status, denied) = invoke(
        app()?,
        json!({
            "jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{
                "name":"create_terminal",
                "arguments":{
                    "device_id":"00000000-0000-0000-0000-000000000001",

                }
            }
        }),
        true,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(denied["result"]["isError"], true);
    assert_eq!(denied["result"]["content"][0]["text"], "NOT_FOUND");
    Ok(())
}

#[tokio::test]
async fn actual_mcp_history_is_durable_scoped_and_payload_free()
-> Result<(), Box<dyn std::error::Error>> {
    use rdc_server_adapters::persistence::SeaRegistry;
    use rdc_server_application::activity::{HistoryEvent, OperationKind, OperationOutcome};
    let temp = tempfile::tempdir()?;
    let url = format!(
        "sqlite://{}?mode=rwc",
        temp.path().join("activity.db").display()
    );
    let root = "a".repeat(64);
    let store = Arc::new(
        SeaRegistry::connect_with_key(&url, &root)
            .await
            .map_err(|e| format!("{e:?}"))?,
    );
    let app = app_with_activity(Some(store.clone()))?;
    let list = json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_devices","arguments":{}}});
    assert_eq!(
        invoke(app.clone(), list.clone(), false).await?.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(invoke(app.clone(), list, true).await?.0, StatusCode::OK);
    let denial = json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"create_terminal",
        "arguments":{"device_id":"00000000-0000-4000-8000-000000000001"}}});
    let (_, reply) = invoke(app, denial, true).await?;
    assert_eq!(reply["result"]["isError"], true);
    let actor = PrincipalRef::new("test-issuer".into(), "test-subject".into())?;
    let stranger = PrincipalRef::new("other-issuer".into(), "test-subject".into())?;
    let reopened = SeaRegistry::connect_with_key(&url, &root)
        .await
        .map_err(|e| format!("{e:?}"))?;
    let history = reopened
        .recent(&actor)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(history.len(), 2);
    assert!(history.iter().any(|entry| matches!(
        entry.event,
        HistoryEvent::Operation {
            operation: OperationKind::ListDevices,
            outcome: OperationOutcome::Ok,
            ..
        }
    )));
    assert!(history.iter().any(|entry| matches!(
        entry.event,
        HistoryEvent::Operation {
            operation: OperationKind::StartProcess,
            outcome: OperationOutcome::Error,
            ..
        }
    )));
    assert!(!format!("{history:?}").contains("private-command-marker"));
    assert!(
        reopened
            .recent(&stranger)
            .await
            .map_err(|e| format!("{e:?}"))?
            .is_empty()
    );
    assert!(
        !std::fs::read(temp.path().join("activity.db-wal"))?
            .windows(b"private-command-marker".len())
            .any(|window| window == b"private-command-marker")
    );
    Ok(())
}

async fn usage_fixture()
-> Result<(tempfile::TempDir, Router, rdc_server_domain::DeviceUuid), Box<dyn std::error::Error>> {
    use rdc_server_adapters::persistence::SeaRegistry;
    use rdc_server_application::activity::{OperationKind, OperationOutcome, OperationRecord};
    use rdc_server_domain::DeviceUuid;

    let temp = tempfile::tempdir()?;
    let url = format!(
        "sqlite://{}?mode=rwc",
        temp.path().join("stats.db").display()
    );
    let store = Arc::new(
        SeaRegistry::connect_with_key(&url, &"a".repeat(64))
            .await
            .map_err(|e| format!("{e:?}"))?,
    );
    let actor = PrincipalRef::new("test-issuer".into(), "test-subject".into())?;
    let stranger = PrincipalRef::new("other-issuer".into(), "test-subject".into())?;
    let other_subject = PrincipalRef::new("test-issuer".into(), "other-subject".into())?;
    let device = DeviceUuid::new(Uuid::parse_str("00000000-0000-4000-8000-000000000001")?)?;
    let record = |operation, device_uuid, outcome, duration_ms| OperationRecord {
        operation,
        device_uuid,
        outcome,
        duration_ms,
    };
    for (principal, value) in [
        (
            &actor,
            record(OperationKind::ListDevices, None, OperationOutcome::Ok, 10),
        ),
        (
            &actor,
            record(
                OperationKind::StartProcess,
                Some(device),
                OperationOutcome::Ok,
                20,
            ),
        ),
        (
            &actor,
            record(
                OperationKind::StartProcess,
                Some(device),
                OperationOutcome::Error,
                60,
            ),
        ),
        (
            &stranger,
            record(
                OperationKind::DownloadFile,
                Some(device),
                OperationOutcome::Ok,
                999,
            ),
        ),
        (
            &other_subject,
            record(
                OperationKind::UploadFile,
                Some(device),
                OperationOutcome::Error,
                999,
            ),
        ),
    ] {
        store
            .append(principal, value)
            .await
            .map_err(|e| format!("{e:?}"))?;
    }
    Ok((temp, app_with_activity(Some(store))?, device))
}

#[tokio::test]
async fn usage_stats_are_bounded_scoped_and_do_not_count_the_query_itself()
-> Result<(), Box<dyn std::error::Error>> {
    let (_temp, app, device) = usage_fixture().await?;
    let request = |args: Value| json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"get_usage_stats","arguments":args}});
    let read = |reply: Value| -> Result<Value, Box<dyn std::error::Error>> {
        assert_ne!(reply["result"]["isError"], true, "{reply}");
        Ok(serde_json::from_str(
            reply["result"]["content"][0]["text"]
                .as_str()
                .ok_or("missing statistics")?,
        )?)
    };
    assert_eq!(
        invoke(app.clone(), request(json!({})), false).await?.0,
        StatusCode::UNAUTHORIZED
    );
    let (_, reply) = invoke(app.clone(), request(json!({})), true).await?;
    let summary = read(reply)?;
    assert_eq!(summary["total"], 3);
    assert_eq!(summary["ok"], 2);
    assert_eq!(summary["error"], 1);
    assert_eq!(summary["mean_duration_ms"], 30);
    assert_eq!(summary["max_duration_ms"], 60);
    assert_eq!(summary["retention_limit"], 1000);
    assert_eq!(
        summary["by_tool"]["create_terminal"],
        json!({"total":2,"ok":1,"error":1,"mean_duration_ms":40,"max_duration_ms":60})
    );
    assert!(summary["by_tool"].get("download_file").is_none());
    assert!(summary["by_tool"].get("upload_file").is_none());
    assert!(summary["first_recorded_unix_ms"].is_u64());
    assert!(summary["last_recorded_unix_ms"].is_u64());
    let (_, reply) = invoke(
        app.clone(),
        request(json!({"device_id":device.value()})),
        true,
    )
    .await?;
    assert_eq!(read(reply)?["total"], 2);
    let (_, reply) = invoke(
        app.clone(),
        request(json!({"device_id":"00000000-0000-4000-8000-000000000099"})),
        true,
    )
    .await?;
    let empty = read(reply)?;
    assert_eq!(empty["total"], 0);
    assert_eq!(empty["mean_duration_ms"], Value::Null);
    assert_eq!(empty["first_recorded_unix_ms"], Value::Null);
    let (_, reply) = invoke(app.clone(), request(json!({"device_id":"bad-id"})), true).await?;
    assert_eq!(reply["result"]["content"][0]["text"], "INVALID_ARGUMENT");
    let (_, reply) = invoke(app, request(json!({})), true).await?;
    assert_eq!(read(reply)?, summary);
    let (_, reply) = invoke(app_with_activity(None)?, request(json!({})), true).await?;
    assert_eq!(reply["result"]["isError"], true);
    assert_eq!(reply["result"]["content"][0]["text"], "UNAVAILABLE");
    Ok(())
}

#[tokio::test]
async fn activity_retention_keeps_newest_rows_and_never_prunes_lifecycle_audit()
-> Result<(), Box<dyn std::error::Error>> {
    use rdc_server_adapters::persistence::SeaRegistry;
    use rdc_server_application::activity::{OperationKind, OperationOutcome, OperationRecord};
    use sea_orm::{ConnectionTrait, Database, DbBackend, Statement};
    let temp = tempfile::tempdir()?;
    let url = format!(
        "sqlite://{}?mode=rwc",
        temp.path().join("activity.db").display()
    );
    let store = SeaRegistry::connect_with_key(&url, &"a".repeat(64))
        .await
        .map_err(|e| format!("{e:?}"))?;
    let db = Database::connect(&url).await?;
    db.execute_unprepared("WITH RECURSIVE seq(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM seq WHERE x<10000) INSERT INTO operation_activity (activity_uuid,recorded_unix_ms,issuer,subject,operation,outcome,duration_ms) SELECT printf('%08d-0000-4000-8000-000000000001',x), x, 'fixture', CASE WHEN x>9000 THEN 'owner' ELSE printf('other-%d',x%20) END, 'list_devices','ok',1 FROM seq").await?;
    db.execute_unprepared("INSERT INTO audit_event (audit_uuid, recorded_unix_ms, issuer, subject, device_uuid, kind) VALUES ('99999999-0000-4000-8000-000000000001', 1, 'fixture','owner','00000000-0000-4000-8000-000000000001','access.unlinked')").await?;
    let actor = PrincipalRef::new("fixture".into(), "owner".into())?;
    let record = OperationRecord {
        operation: OperationKind::StartProcess,
        device_uuid: None,
        outcome: OperationOutcome::Ok,
        duration_ms: 1,
    };
    store
        .append(&actor, record)
        .await
        .map_err(|e| format!("{e:?}"))?;
    let new_actor = PrincipalRef::new("fixture".into(), "new".into())?;
    store
        .append(&new_actor, record)
        .await
        .map_err(|e| format!("{e:?}"))?;
    let counts = db.query_one_raw(Statement::from_string(DbBackend::Sqlite, "SELECT COUNT(*) AS total, SUM(CASE WHEN subject='owner' THEN 1 ELSE 0 END) AS owner_count FROM operation_activity")).await?.ok_or("missing counts")?;
    assert_eq!(counts.try_get::<i64>("", "total")?, 10000);
    assert_eq!(counts.try_get::<i64>("", "owner_count")?, 1000);
    assert_eq!(
        store
            .recent(&actor)
            .await
            .map_err(|e| format!("{e:?}"))?
            .len(),
        100
    );
    let stats = store
        .usage_stats(&actor, None)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(stats.counts.total(), 1000);
    assert_eq!(stats.counts.ok, 1000);
    assert_eq!(stats.counts.error, 0);
    assert_eq!(stats.counts.mean_duration_ms(), Some(1));
    assert_eq!(
        stats
            .by_tool
            .get(&OperationKind::StartProcess)
            .map(rdc_server_application::activity::UsageCounts::total),
        Some(1)
    );
    assert_eq!(store.audit_count().await.map_err(|e| format!("{e:?}"))?, 1);
    Ok(())
}

/// The pinned official MCP SDK can authenticate and discover RDC tools over an
/// actual loopback HTTP listener, not merely an in-memory `Router::oneshot`.
#[tokio::test]
async fn official_mcp_sdk_client_connects_and_discovers_real_tools()
-> Result<(), Box<dyn std::error::Error>> {
    use rmcp::{
        ClientLifecycleMode, ClientServiceExt as _,
        model::{ClientConfig, ProtocolVersion},
        transport::{
            StreamableHttpClientTransport,
            streamable_http_client::StreamableHttpClientTransportConfig,
        },
    };
    use std::time::Duration;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/mcp", listener.local_addr()?);
    let app = app()?;
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::AUTHORIZATION,
        reqwest::header::HeaderValue::from_str(&format!("Bearer {TOKEN}"))?,
    );
    let http = reqwest::Client::builder()
        .default_headers(headers)
        .build()?;
    let transport = StreamableHttpClientTransport::with_client(
        http,
        StreamableHttpClientTransportConfig::with_uri(url),
    );
    let client = tokio::time::timeout(
        Duration::from_secs(8),
        ClientConfig::default().serve_with_lifecycle(
            transport,
            ClientLifecycleMode::Auto {
                preferred_versions: vec![ProtocolVersion::V_2026_07_28],
                legacy_version: None,
            },
        ),
    )
    .await??;
    let listed = tokio::time::timeout(Duration::from_secs(8), client.list_tools(None)).await??;
    assert!(listed.tools.iter().any(|tool| tool.name == "proxy_open"));
    assert!(
        listed
            .tools
            .iter()
            .any(|tool| tool.name == "create_terminal")
    );
    client.cancel().await?;
    server.abort();
    let _ = server.await;
    Ok(())
}

// Exercise an official client across *both* HTTP boundaries. The upstream is
// the actual rmcp server from app(); only the device data-WSS hop is replaced
// by a test-only loopback HTTP forwarding adapter.
mod sdk_gateway {
    use super::{TOKEN, app};
    use axum::{Router, http::StatusCode};
    use rdc_server_adapters::{
        http::{self, HttpState, ServiceCredential},
        memory::MemoryStore,
    };
    use rdc_server_application::{
        Capabilities, ConnectionProjection, Inventory, OperatingSystem, PortFuture,
        RegisteredDevice,
        proxy::{
            ProxyBody, ProxyBodyFuture, ProxyControl, ProxyError, ProxyFuture, ProxyPort,
            ProxyRequestInput, ProxyResponse, ProxyStreamResponse,
        },
        routing::ConnectionLease,
        terminals::CurrentTerminalRoute,
    };
    use rdc_server_domain::{
        AccessGrant, DeviceRegistration, DeviceUuid, KeyFingerprint, PrincipalRef,
        route::{ConnectionUuid, DeviceBootUuid, ProxySessionUuid, ServerEpochUuid},
    };
    use rmcp::{
        ClientLifecycleMode, ClientServiceExt as _,
        model::{CallToolRequestParams, ClientConfig, ProtocolVersion},
        transport::{
            StreamableHttpClientTransport,
            streamable_http_client::StreamableHttpClientTransportConfig,
        },
    };
    use std::{sync::Arc, time::Duration};
    use uuid::Uuid;

    const DEVICE: &str = "00000000-0000-0000-0000-000000000001";
    const GATEWAY_TOKEN: &str = "rdc-gateway-fixture-token-000000000000000000";

    struct FixedRoute(ConnectionLease);
    impl CurrentTerminalRoute for FixedRoute {
        fn current(&self, _: DeviceUuid) -> PortFuture<'_, Option<ConnectionLease>> {
            Box::pin(async move { Ok(Some(self.0)) })
        }
    }

    struct HttpBody(reqwest::Response);
    impl ProxyBody for HttpBody {
        fn next(&mut self) -> ProxyBodyFuture<'_> {
            Box::pin(async move {
                match self.0.chunk().await {
                    Ok(Some(chunk)) => Some(Ok(chunk.to_vec())),
                    Ok(None) => None,
                    Err(_) => Some(Err(ProxyError::Unavailable)),
                }
            })
        }
    }

    /// The test bridge intentionally does no network discovery: the selected
    /// device port is the one literal-loopback MCP service bound by the fixture.
    struct LoopbackMcpPort {
        port: u16,
    }
    impl ProxyPort for LoopbackMcpPort {
        fn open<'a>(
            &'a self,
            _: &'a PrincipalRef,
            _: ConnectionLease,
            port: u16,
            base_path: &'a str,
        ) -> ProxyFuture<'a, ProxySessionUuid> {
            Box::pin(async move {
                if port != self.port || base_path != "/" {
                    return Err(ProxyError::InvalidInput);
                }
                ProxySessionUuid::new(Uuid::from_u128(20)).map_err(|_| ProxyError::Unavailable)
            })
        }
        fn request<'a>(
            &'a self,
            _: &'a PrincipalRef,
            _: ConnectionLease,
            _: ProxyRequestInput,
        ) -> ProxyFuture<'a, ProxyResponse> {
            Box::pin(async { Err(ProxyError::Unavailable) })
        }
        fn request_stream<'a>(
            &'a self,
            _: &'a PrincipalRef,
            _: ConnectionLease,
            request: ProxyRequestInput,
        ) -> ProxyFuture<'a, ProxyStreamResponse> {
            Box::pin(async move {
                let method = reqwest::Method::from_bytes(request.method.as_bytes())
                    .map_err(|_| ProxyError::InvalidInput)?;
                let url = format!("http://127.0.0.1:{}{}", self.port, request.path);
                let mut send = reqwest::Client::new().request(method, url);
                for (name, value) in request.headers {
                    send = send.header(&name, &value);
                }
                let response = send
                    .body(request.body)
                    .send()
                    .await
                    .map_err(|_| ProxyError::Unavailable)?;
                let status = response.status().as_u16();
                let headers = response
                    .headers()
                    .iter()
                    .filter_map(|(name, value)| {
                        Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned()))
                    })
                    .collect();
                Ok(ProxyStreamResponse {
                    status,
                    headers,
                    body: Box::new(HttpBody(response)),
                })
            })
        }
        fn close<'a>(
            &'a self,
            _: &'a PrincipalRef,
            _: ConnectionLease,
            _: ProxySessionUuid,
        ) -> ProxyFuture<'a, ()> {
            Box::pin(async { Ok(()) })
        }
    }

    fn gateway_app(port: u16) -> Result<Router, Box<dyn std::error::Error>> {
        let device = DeviceUuid::new(Uuid::from_u128(1))?;
        let principal = PrincipalRef::new("test-issuer".into(), "test-subject".into())?;
        let key = KeyFingerprint::new([1; 32]);
        let mut registration = DeviceRegistration::pending(device, "sdk-test-device".into(), key)?;
        registration.approve(key)?;
        let store = Arc::new(MemoryStore::default());
        store
            .insert(
                RegisteredDevice {
                    registration,
                    os: OperatingSystem::Linux,
                    architecture: "x86_64".into(),
                },
                AccessGrant::new(principal.clone(), device),
                ConnectionProjection {
                    online: true,
                    last_seen_unix_ms: Some(1),
                    generation: Some(1),
                    capabilities: Capabilities {
                        terminal: false,
                        files: false,
                        http_proxy: true,
                    },
                },
            )
            .map_err(|error| format!("{error:?}"))?;
        let inventory = Arc::new(Inventory::new(store.clone(), store.clone(), store));
        let lease = ConnectionLease {
            device_uuid: device,
            boot_uuid: DeviceBootUuid::new(Uuid::from_u128(2))?,
            connection_uuid: ConnectionUuid::new(Uuid::from_u128(3))?,
            server_epoch_uuid: ServerEpochUuid::new(Uuid::from_u128(4))?,
            generation: 1,
        };
        let proxy = Arc::new(ProxyControl::new(
            inventory.clone(),
            Arc::new(FixedRoute(lease)),
            Arc::new(LoopbackMcpPort { port }),
        ));
        let state = HttpState::new(
            inventory,
            Some(ServiceCredential::new(GATEWAY_TOKEN.into(), principal)?),
        )
        .with_proxy(proxy);
        Ok(http::router(state).0)
    }

    fn sdk_http(include_upstream: bool) -> Result<reqwest::Client, Box<dyn std::error::Error>> {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::AUTHORIZATION,
            reqwest::header::HeaderValue::from_static(
                "Bearer rdc-gateway-fixture-token-000000000000000000",
            ),
        );
        if include_upstream {
            headers.insert(
                "x-rdc-upstream-authorization",
                reqwest::header::HeaderValue::from_str(&format!("Bearer {TOKEN}"))?,
            );
        }
        Ok(reqwest::Client::builder()
            .default_headers(headers)
            .build()?)
    }

    #[tokio::test]
    async fn official_client_discovers_real_upstream_mcp_through_authorized_gateway()
    -> Result<(), Box<dyn std::error::Error>> {
        let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = upstream.local_addr()?.port();
        let upstream_app = app()?;
        let target_task = tokio::spawn(async move { axum::serve(upstream, upstream_app).await });
        let gateway = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!(
            "http://{}/devices/{DEVICE}/{port}/mcp",
            gateway.local_addr()?
        );
        let gateway_app = gateway_app(port)?;
        let gateway_task = tokio::spawn(async move { axum::serve(gateway, gateway_app).await });

        let denied = sdk_http(false)?
            .post(&url)
            .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
            .send()
            .await?;
        assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
        // An upstream service token alone never authenticates an RDC caller.
        let missing_rdc = reqwest::Client::new()
            .post(&url)
            .header("x-rdc-upstream-authorization", format!("Bearer {TOKEN}"))
            .json(&serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
            .send()
            .await?;
        assert_eq!(missing_rdc.status(), StatusCode::UNAUTHORIZED);

        let transport = StreamableHttpClientTransport::with_client(
            sdk_http(true)?,
            StreamableHttpClientTransportConfig::with_uri(url),
        );
        let client = tokio::time::timeout(
            Duration::from_secs(10),
            ClientConfig::default().serve_with_lifecycle(
                transport,
                ClientLifecycleMode::Auto {
                    preferred_versions: vec![ProtocolVersion::V_2026_07_28],
                    legacy_version: None,
                },
            ),
        )
        .await??;
        let listed =
            tokio::time::timeout(Duration::from_secs(10), client.list_tools(None)).await??;
        assert!(listed.tools.iter().any(|tool| tool.name == "proxy_open"));
        assert!(
            listed
                .tools
                .iter()
                .any(|tool| tool.name == "create_terminal")
        );
        // Real SDK tools/call also traverses Gateway. The remote MCP server
        // does not grant any device, so the command must not run.
        let args = serde_json::json!({
            "device_id": DEVICE,
        });
        let called = tokio::time::timeout(
            Duration::from_secs(10),
            client.call_tool(
                CallToolRequestParams::new("create_terminal")
                    .with_arguments(args.as_object().ok_or("invalid tool arguments")?.clone()),
            ),
        )
        .await??;
        assert_eq!(called.is_error, Some(true));
        assert!(format!("{called:?}").contains("NOT_FOUND"));
        client.cancel().await?;
        gateway_task.abort();
        target_task.abort();
        let _ = gateway_task.await;
        let _ = target_task.await;
        Ok(())
    }

    #[tokio::test]
    async fn ordinary_http_target_can_require_independent_basic_and_api_key()
    -> Result<(), Box<dyn std::error::Error>> {
        use axum::{
            http::{HeaderMap, header::AUTHORIZATION},
            routing::get,
        };
        async fn check_target(headers: HeaderMap) -> (StatusCode, &'static str) {
            let basic = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok());
            let api_key = headers.get("x-api-key").and_then(|v| v.to_str().ok());
            if basic == Some("Basic dXNlcjpwYXNz") && api_key == Some("target-key") {
                (StatusCode::OK, "local-http-authorized")
            } else {
                (StatusCode::UNAUTHORIZED, "downstream-not-authorized")
            }
        }
        let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = upstream.local_addr()?.port();
        let service = Router::new().route("/check", get(check_target));
        let upstream_task = tokio::spawn(async move { axum::serve(upstream, service).await });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!(
            "http://{}/devices/{DEVICE}/{port}/http/check",
            listener.local_addr()?
        );
        let gateway = gateway_app(port)?;
        let gateway_task = tokio::spawn(async move { axum::serve(listener, gateway).await });

        let request = || {
            reqwest::Client::new()
                .get(&url)
                .header("x-rdc-upstream-authorization", "Basic dXNlcjpwYXNz")
                .header("x-rdc-upstream-header-x-api-key", "target-key")
        };
        let missing_rdc = request().send().await?;
        assert_eq!(missing_rdc.status(), StatusCode::UNAUTHORIZED);
        let permitted = request().bearer_auth(GATEWAY_TOKEN).send().await?;
        assert_eq!(permitted.status(), StatusCode::OK);
        assert_eq!(permitted.text().await?, "local-http-authorized");
        let missing_basic = reqwest::Client::new()
            .get(&url)
            .bearer_auth(GATEWAY_TOKEN)
            .header("x-rdc-upstream-header-x-api-key", "target-key")
            .send()
            .await?;
        assert_eq!(missing_basic.status(), StatusCode::UNAUTHORIZED);

        gateway_task.abort();
        upstream_task.abort();
        let _ = gateway_task.await;
        let _ = upstream_task.await;
        Ok(())
    }

    /// Opt-in full network acceptance: real separately spawned RDC server,
    /// registered RDC device client, auxiliary mTLS WSS and local MCP service.
    /// Secrets and the address come from the ephemeral test harness, not Git.
    #[tokio::test]
    #[ignore = "requires an explicitly started RDC client, server and local MCP target over mTLS WSS"]
    async fn official_sdk_reaches_real_client_through_both_wss_channels()
    -> Result<(), Box<dyn std::error::Error>> {
        let endpoint = std::env::var("RDC_E2E_GATEWAY_URL")?;
        let rdc_token = std::env::var("RDC_E2E_GATEWAY_TOKEN")?;
        let local_token = std::env::var("RDC_E2E_TARGET_TOKEN")?;
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::AUTHORIZATION,
            reqwest::header::HeaderValue::from_str(&format!("Bearer {rdc_token}"))?,
        );
        headers.insert(
            "x-rdc-upstream-authorization",
            reqwest::header::HeaderValue::from_str(&format!("Bearer {local_token}"))?,
        );
        let transport = StreamableHttpClientTransport::with_client(
            reqwest::Client::builder()
                .default_headers(headers)
                .build()?,
            StreamableHttpClientTransportConfig::with_uri(endpoint),
        );
        let client = tokio::time::timeout(
            Duration::from_secs(15),
            ClientConfig::default().serve_with_lifecycle(
                transport,
                ClientLifecycleMode::Auto {
                    preferred_versions: vec![ProtocolVersion::V_2026_07_28],
                    legacy_version: None,
                },
            ),
        )
        .await??;
        let tools =
            tokio::time::timeout(Duration::from_secs(15), client.list_tools(None)).await??;
        assert!(
            tools
                .tools
                .iter()
                .any(|tool| tool.name == "create_terminal")
        );
        assert!(tools.tools.iter().any(|tool| tool.name == "proxy_open"));
        let args = serde_json::json!({
            "device_id": DEVICE,
        });
        let denied = tokio::time::timeout(
            Duration::from_secs(15),
            client.call_tool(
                CallToolRequestParams::new("create_terminal")
                    .with_arguments(args.as_object().ok_or("bad test args")?.clone()),
            ),
        )
        .await??;
        assert_eq!(denied.is_error, Some(true));
        assert!(format!("{denied:?}").contains("NOT_FOUND"));
        client.cancel().await?;
        Ok(())
    }
}

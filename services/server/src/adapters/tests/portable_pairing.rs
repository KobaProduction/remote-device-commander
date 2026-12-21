//! Fresh portable client through real TLS/WSS, `SQLite` and authenticated browser handlers.
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use rdc_server_adapters::{
    browser_http::BrowserAccess,
    browser_sessions::{BrowserSessions, CreatedSession},
    device_gateway::DeviceCommandGateway,
    device_transport::{DataChannelAdmissions, TransportPolicy, TransportState, serve_wss},
    http::{HttpState, router},
    live_routes::{LiveRoutes, SystemClock},
    pairing::PairingHub,
    persistence::SeaRegistry,
};
use rdc_server_application::{Inventory, registry::RegistryCommands, routing::ConnectionLifecycle};
use rdc_server_domain::{PrincipalRef, route::ServerEpochUuid};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Arc,
    time::Duration,
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

struct OwnedChild(Child);
impl Drop for OwnedChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Fixture {
    app: axum::Router,
    origin: String,
    owner: CreatedSession,
    stranger: CreatedSession,
    commands: Arc<RegistryCommands>,
    store: Arc<SeaRegistry>,
    shutdown: CancellationToken,
    _tasks: tokio::task::JoinSet<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

async fn fixture(directory: &Path) -> TestResult<Fixture> {
    let store = Arc::new(
        SeaRegistry::connect_with_key(
            &format!(
                "sqlite://{}?mode=rwc",
                directory.join("registry.db").display()
            ),
            &"11".repeat(32),
        )
        .await
        .map_err(|e| format!("{e:?}"))?,
    );
    let routes = Arc::new(LiveRoutes::new(
        ServerEpochUuid::new(uuid::Uuid::new_v4())?,
        store.clone(),
    ));
    let clock = Arc::new(SystemClock::default());
    let lifecycle = Arc::new(ConnectionLifecycle::new(
        store.clone(),
        routes.clone(),
        clock.clone(),
    ));
    let inventory = Arc::new(Inventory::new(store.clone(), store.clone(), routes.clone()));
    let commands = Arc::new(RegistryCommands::new(store.clone(), routes.clone()));
    let pairing = PairingHub::new(store.clone(), commands.clone(), true);
    let state = TransportState::with_data_and_pairing(
        lifecycle,
        routes.clone(),
        Arc::new(DeviceCommandGateway::new(routes)),
        TransportPolicy::default(),
        Arc::new(DataChannelAdmissions::default()),
        Some(pairing.clone()),
    );
    let sessions = Arc::new(BrowserSessions::new(clock, 8));
    let owner = fixture_session(&sessions, "owner")?;
    let stranger = fixture_session(&sessions, "stranger")?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let backend = listener.local_addr()?;
    let edge = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("https://{}", edge.local_addr()?);
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()])?;
    fs::write(directory.join("ca.pem"), cert.cert.pem())?;
    let tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(
        vec![cert.cert.der().clone()],
        rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
    )?;
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
    let shutdown = CancellationToken::new();
    let mut tasks = tokio::task::JoinSet::new();
    let stop = shutdown.clone();
    tasks.spawn(async move {
        let _ = serve_wss(listener, state, stop).await;
    });
    tasks.spawn(async move {
        let mut connections = tokio::task::JoinSet::new();
        while let Ok((socket, _)) = edge.accept().await {
            let acceptor = acceptor.clone();
            connections.spawn(async move {
                if let (Ok(mut tls), Ok(mut upstream)) = (
                    acceptor.accept(socket).await,
                    tokio::net::TcpStream::connect(backend).await,
                ) {
                    let _ = tokio::io::copy_bidirectional(&mut tls, &mut upstream).await;
                }
            });
            while connections.try_join_next().is_some() {}
        }
    });
    let app = router(
        HttpState::new(inventory, None)
            .with_browser(Arc::new(BrowserAccess::new(sessions, origin.clone())))
            .with_pairing(Some(pairing))
            .with_activity(Some(store.clone())),
    )
    .0;
    Ok(Fixture {
        app,
        origin,
        owner,
        stranger,
        commands,
        store,
        shutdown,
        _tasks: tasks,
    })
}

fn fixture_session(sessions: &BrowserSessions, subject: &str) -> TestResult<CreatedSession> {
    Ok(sessions
        .create(
            PrincipalRef::new("fixture".into(), subject.into())?,
            None,
            u64::MAX,
        )
        .map_err(|error| format!("{error:?}"))?)
}

#[tokio::test]
async fn manual_lookup_is_browser_only_bounded_and_masks_unknown_codes() -> TestResult<()> {
    let directory = tempfile::tempdir()?;
    let f = fixture(directory.path()).await?;
    let path = "/api/v1/pairings/lookup";
    let body = json!({"verification_code":"0123456789"});
    assert_eq!(
        f.request("POST", path, None, false, Some(body.clone()))
            .await?
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        f.request("POST", path, Some(&f.owner), false, Some(body.clone()))
            .await?
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        f.request(
            "POST",
            path,
            Some(&f.owner),
            true,
            Some(json!({"verification_code":"bad"}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    for _ in 1..128 {
        assert_eq!(
            f.request("POST", path, Some(&f.owner), true, Some(body.clone()))
                .await?
                .0,
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(
        f.request("POST", path, Some(&f.stranger), true, Some(body))
            .await?
            .0,
        StatusCode::TOO_MANY_REQUESTS
    );
    Ok(())
}

#[tokio::test]
async fn bulk_unlink_requires_authenticated_browser_mutation() -> TestResult<()> {
    let directory = tempfile::tempdir()?;
    fixture(directory.path())
        .await?
        .assert_bulk_unlink_boundary()
        .await
}

#[tokio::test]
async fn activity_endpoint_requires_browser_identity_and_is_account_scoped() -> TestResult<()> {
    use rdc_server_application::activity::{
        ActivityRepository, OperationKind, OperationOutcome, OperationRecord,
    };
    let directory = tempfile::tempdir()?;
    let f = fixture(directory.path()).await?;
    let owner = PrincipalRef::new("fixture".into(), "owner".into())?;
    f.store
        .append(
            &owner,
            OperationRecord {
                operation: OperationKind::ListDevices,
                device_uuid: None,
                outcome: OperationOutcome::Ok,
                duration_ms: 23,
            },
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
    let path = "/api/v1/activity";
    assert_eq!(
        f.request("GET", path, None, false, None).await?.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, page) = f
        .request("GET", path, Some(&f.stranger), false, None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["items"], json!([]));
    let (status, page) = f.request("GET", path, Some(&f.owner), false, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["total"], "1");
    assert!(page["next_cursor"].is_null());
    assert_eq!(page["items"][0]["kind"], "mcp.list_devices");
    assert_eq!(page["items"][0]["duration_ms"], "23");
    assert_eq!(page["items"][0]["outcome"], "ok");
    let (status, _) = f
        .request(
            "GET",
            "/api/v1/activity?limit=0",
            Some(&f.owner),
            false,
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(page["items"][0].get("issuer").is_none());
    assert!(page["items"][0].get("subject").is_none());
    Ok(())
}

async fn seed_activity_pages(f: &Fixture) -> TestResult<rdc_server_domain::DeviceUuid> {
    use rdc_server_application::activity::{
        ActivityRepository, OperationKind, OperationOutcome, OperationRecord,
    };
    use rdc_server_domain::DeviceUuid;
    let owner = PrincipalRef::new("fixture".into(), "owner".into())?;
    let other = PrincipalRef::new("fixture".into(), "stranger".into())?;
    let first = DeviceUuid::new(uuid::Uuid::from_u128(1))?;
    let second = DeviceUuid::new(uuid::Uuid::from_u128(2))?;
    for (actor, device, count) in [
        (&owner, first, 101),
        (&owner, second, 2),
        (&other, first, 1),
    ] {
        for _ in 0..count {
            f.store
                .append(
                    actor,
                    OperationRecord {
                        operation: OperationKind::StartProcess,
                        device_uuid: Some(device),
                        outcome: OperationOutcome::Ok,
                        duration_ms: 1,
                    },
                )
                .await
                .map_err(|e| format!("{e:?}"))?;
        }
    }
    Ok(first)
}

#[tokio::test]
async fn activity_pages_cover_retained_history_and_filter_by_device() -> TestResult<()> {
    let directory = tempfile::tempdir()?;
    let f = fixture(directory.path()).await?;
    let first = seed_activity_pages(&f).await?;
    let path = format!("/api/v1/activity?limit=100&device_uuid={}", first.value());
    let (status, page) = f.request("GET", &path, Some(&f.owner), false, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["total"], "101");
    let items = page["items"].as_array().ok_or("missing first page")?;
    assert_eq!(items.len(), 100);
    let cursor = page["next_cursor"].as_str().ok_or("missing cursor")?;
    let (status, last) = f
        .request(
            "GET",
            &format!("{path}&cursor={cursor}"),
            Some(&f.owner),
            false,
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(last["total"], "101");
    assert_eq!(last["items"].as_array().map(Vec::len), Some(1));
    assert!(last["next_cursor"].is_null());
    assert!(
        items
            .iter()
            .all(|item| item["id"] != last["items"][0]["id"])
    );
    assert!(
        items
            .iter()
            .chain(last["items"].as_array().ok_or("missing last page")?)
            .all(|item| item["device_uuid"] == first.value().to_string())
    );
    let (status, strangers) = f
        .request("GET", &path, Some(&f.stranger), false, None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(strangers["total"], "1");
    let (status, all) = f
        .request(
            "GET",
            "/api/v1/activity?limit=1",
            Some(&f.owner),
            false,
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(all["total"], "103");
    assert_eq!(
        f.request(
            "GET",
            "/api/v1/activity?cursor=invalid",
            Some(&f.owner),
            false,
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        f.request(
            "GET",
            "/api/v1/activity?device_uuid=invalid",
            None,
            false,
            None
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    Ok(())
}

impl Fixture {
    async fn request(
        &self,
        method: &str,
        uri: &str,
        session: Option<&CreatedSession>,
        csrf: bool,
        body: Option<Value>,
    ) -> TestResult<(StatusCode, Value)> {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("origin", &self.origin);
        if let Some(session) = session {
            builder = builder.header(
                "cookie",
                format!("__Host-rdc_session={}", session.cookie_value),
            );
            if csrf {
                builder = builder.header("x-rdc-csrf", &session.view.csrf_token);
            }
        }
        let body = if let Some(value) = body {
            builder = builder.header("content-type", "application/json");
            Body::from(value.to_string())
        } else {
            Body::empty()
        };
        let response = self.app.clone().oneshot(builder.body(body)?).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            if bytes.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&bytes)?
            },
        ))
    }

    async fn assert_bulk_unlink_boundary(&self) -> TestResult<()> {
        let path = "/api/v1/devices";
        assert_eq!(
            self.request("DELETE", path, None, false, None).await?.0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            self.request("DELETE", path, Some(&self.owner), false, None)
                .await?
                .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            self.request("DELETE", path, Some(&self.stranger), true, None)
                .await?
                .0,
            StatusCode::NO_CONTENT
        );
        Ok(())
    }
}

fn start_client(
    directory: &Path,
    binary: &Path,
    origin: &str,
    extra: &[&str],
) -> TestResult<OwnedChild> {
    start_client_with_mode(directory, binary, origin, extra, true)
}

fn start_client_with_mode(
    directory: &Path,
    binary: &Path,
    origin: &str,
    extra: &[&str],
    once: bool,
) -> TestResult<OwnedChild> {
    let log = fs::File::create(directory.join("client.log"))?;
    let mut command = Command::new(binary);
    if once {
        command.arg("--once");
    }
    Ok(OwnedChild(
        command
            .current_dir(directory.join("launch-work"))
            .arg("--portable")
            .arg("--server")
            .arg(origin)
            .arg("--ca-cert")
            .arg(directory.join("ca.pem"))
            .args(extra)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log))
            .spawn()?,
    ))
}

async fn offer(directory: &Path, child: &mut OwnedChild) -> TestResult<(String, String)> {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let log = fs::read_to_string(directory.join("client.log"))?;
            if let Some((id, code)) = log
                .lines()
                .find_map(|line| line.split_once("?pairing="))
                .and_then(|(_, suffix)| suffix.split_once("#confirm="))
            {
                let uuid = uuid::Uuid::parse_str(id)?;
                assert!(!uuid.is_nil());
                assert_eq!(code.len(), 10);
                assert!(code.bytes().all(|byte| byte.is_ascii_hexdigit()));
                if let Some(manual) = log
                    .lines()
                    .find_map(|line| line.strip_prefix("Verification code: "))
                {
                    assert!(manual == code, "manual code differs from link");
                }
                return Ok((id.to_owned(), code.to_owned()));
            }
            if child.0.try_wait()?.is_some() {
                return Err("client stopped before offering pairing".into());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await?
}

async fn wait_success(child: &mut OwnedChild) -> TestResult<()> {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Some(status) = child.0.try_wait()? {
                return if status.success() {
                    Ok(())
                } else {
                    Err("client failed to attach".into())
                };
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await?
}

async fn pending_device_path(f: &Fixture, pairing: &str) -> TestResult<String> {
    let path = format!("/api/v1/pairings/{pairing}");
    assert_eq!(
        f.request("GET", &path, None, false, None).await?.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, preview) = f.request("GET", &path, Some(&f.owner), false, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(preview.get("verification_code").is_none());
    let device = preview["device_uuid"]
        .as_str()
        .ok_or("missing device")?
        .to_owned();
    let device_path = format!("/api/v1/devices/{device}");
    assert_eq!(
        f.request("GET", &device_path, Some(&f.owner), false, None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    Ok(device_path)
}

async fn approve(f: &Fixture, pairing: &str, code: &str) -> TestResult<String> {
    approve_as(f, pairing, code, &f.owner).await
}

async fn approve_as(
    f: &Fixture,
    pairing: &str,
    code: &str,
    account: &CreatedSession,
) -> TestResult<String> {
    let device_path = pending_device_path(f, pairing).await?;
    assert_lookup(f, pairing, code, account).await?;
    // Looking up the code does not consume the request or create a grant.
    assert_eq!(
        f.request("GET", &device_path, Some(account), false, None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    confirm_as(f, pairing, code, account).await?;
    Ok(device_path)
}

async fn assert_lookup(
    f: &Fixture,
    pairing: &str,
    code: &str,
    account: &CreatedSession,
) -> TestResult<()> {
    let lookup = "/api/v1/pairings/lookup";
    let body = json!({"verification_code":code});
    assert_eq!(
        f.request("POST", lookup, None, false, Some(body.clone()))
            .await?
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        f.request("POST", lookup, Some(account), false, Some(body.clone()))
            .await?
            .0,
        StatusCode::FORBIDDEN
    );
    let (status, located) = f
        .request(
            "POST",
            lookup,
            Some(account),
            true,
            Some(json!({"verification_code":code.to_ascii_lowercase()})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(located, json!({"pairing_uuid":pairing}));
    Ok(())
}

async fn confirm_as(
    f: &Fixture,
    pairing: &str,
    code: &str,
    account: &CreatedSession,
) -> TestResult<()> {
    let lookup = "/api/v1/pairings/lookup";
    let body = json!({"verification_code":code});
    let confirm = format!("/api/v1/pairings/{pairing}/confirm");
    assert_eq!(
        f.request("POST", &confirm, Some(account), false, Some(body.clone()))
            .await?
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        f.request(
            "POST",
            &confirm,
            Some(&f.stranger),
            true,
            Some(json!({"verification_code":"wrong"}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        f.request("POST", &confirm, Some(account), true, Some(body.clone()))
            .await?
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        f.request("POST", &confirm, Some(account), true, Some(body.clone()))
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        f.request("POST", lookup, Some(account), true, Some(body))
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires a freshly built native client specified by RDC_E2E_CLIENT_BINARY"]
async fn persistent_stop_preserves_identity_and_uninstall_revokes_it() -> TestResult<()> {
    use rdc_server_application::DeviceRegistry;
    use rdc_server_domain::{DeviceUuid, EnrollmentStatus};
    let directory = tempfile::tempdir()?;
    let binary = directory.path().join(if cfg!(windows) {
        "remote-device-commander.exe"
    } else {
        "remote-device-commander"
    });
    fs::copy(std::env::var("RDC_E2E_CLIENT_BINARY")?, &binary)?;
    fs::create_dir(directory.path().join("launch-work"))?;
    let f = fixture(directory.path()).await?;
    let mut client = start_client_with_mode(directory.path(), &binary, &f.origin, &[], false)?;
    let (pairing, code) = offer(directory.path(), &mut client).await?;
    let path = approve(&f, &pairing, &code).await?;
    wait_online(&f, &path, &f.owner).await?;
    check_control(&f, &path).await?;
    drop(client);
    let id = DeviceUuid::new(uuid::Uuid::parse_str(
        path.rsplit('/').next().ok_or("device id")?,
    )?)?;
    let status = async || -> TestResult<EnrollmentStatus> {
        Ok(f.store
            .get(id)
            .await
            .map_err(|e| format!("{e:?}"))?
            .ok_or("missing device")?
            .registration
            .status())
    };
    assert_eq!(status().await?, EnrollmentStatus::Approved);
    let impostor = rdc_server_application::routing::VerifiedDevice {
        device_uuid: id,
        key: rdc_server_domain::KeyFingerprint::new([42; 32]),
        expires_unix_ms: u64::MAX,
    };
    assert!(f.commands.unregister(impostor).await.is_err());
    assert_eq!(status().await?, EnrollmentStatus::Approved);
    let mut restarted = start_client(directory.path(), &binary, &f.origin, &[])?;
    wait_success(&mut restarted).await?;
    let data = directory.path().join("remote-device-commander-data");
    for _ in 0..2 {
        let mut removal = OwnedChild(
            Command::new(&binary)
                .arg("--unregister")
                .arg("--data-dir")
                .arg(&data)
                .arg("--config")
                .arg(data.join("device.json"))
                .arg("--ca-cert")
                .arg(directory.path().join("ca.pem"))
                .current_dir(directory.path())
                .spawn()?,
        );
        wait_success(&mut removal).await?;
        assert_eq!(status().await?, EnrollmentStatus::Revoked);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a freshly built native client specified by RDC_E2E_CLIENT_BINARY"]
async fn portable_pairing_attaches_and_account_removal_revokes_access() -> TestResult<()> {
    let source = PathBuf::from(std::env::var("RDC_E2E_CLIENT_BINARY")?);
    let directory = tempfile::tempdir()?;
    let binary = directory.path().join(if cfg!(windows) {
        "remote-device-commander.exe"
    } else {
        "remote-device-commander"
    });
    fs::copy(source, &binary)?;
    fs::create_dir(directory.path().join("launch-work"))?;
    let f = fixture(directory.path()).await?;
    let mut client = start_client(directory.path(), &binary, &f.origin, &[])?;
    let (pairing, code) = offer(directory.path(), &mut client).await?;
    let device_path = approve(&f, &pairing, &code).await?;
    wait_success(&mut client).await?;
    let log = fs::read_to_string(directory.path().join("client.log"))?;
    assert!(log.contains("Remote Device Commander Client v"));
    assert!(log.contains("generated P-256"));
    assert!(log.contains("heartbeat=ok"));
    let profile = directory.path().join("remote-device-commander-data");
    let identity = fs::read(profile.join("device.json"))?;
    for name in ["device.env", "device.key", "device.csr", "files"] {
        assert!(!profile.join(name).exists());
    }
    assert!(log.contains(&format!(
        "[config] Working directory: {}",
        directory.path().join("launch-work").display()
    )));
    assert_eq!(
        f.request("GET", &device_path, Some(&f.owner), false, None)
            .await?
            .0,
        StatusCode::OK
    );
    assert_eq!(
        f.request("GET", &device_path, Some(&f.stranger), false, None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    let mut restarted = start_client(directory.path(), &binary, &f.origin, &[])?;
    wait_success(&mut restarted).await?;
    assert!(fs::read(profile.join("device.json"))? == identity);
    let log = fs::read_to_string(directory.path().join("client.log"))?;
    assert!(!log.contains("Verification code: "));
    assert!(log.contains("heartbeat=ok"));
    assert_eq!(
        f.request("DELETE", &device_path, Some(&f.stranger), true, None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        f.request("DELETE", &device_path, Some(&f.owner), false, None)
            .await?
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        f.request("DELETE", &device_path, Some(&f.owner), true, None)
            .await?
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        f.request("GET", &device_path, Some(&f.owner), false, None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        f.request("DELETE", &device_path, Some(&f.owner), true, None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    assert!(profile.join("device.json").is_file());
    let mut relinked = start_client(directory.path(), &binary, &f.origin, &["--pair"])?;
    let (pairing, code) = offer(directory.path(), &mut relinked).await?;
    assert_eq!(approve(&f, &pairing, &code).await?, device_path);
    wait_success(&mut relinked).await?;
    assert!(fs::read(profile.join("device.json"))? == identity);
    assert_eq!(
        f.request("GET", &device_path, Some(&f.owner), false, None)
            .await?
            .0,
        StatusCode::OK
    );
    assert_bulk_unlink_isolated(&f, &device_path).await?;
    assert!(fs::read(profile.join("device.json"))? == identity);
    Ok(())
}

async fn assert_bulk_unlink_isolated(f: &Fixture, device_path: &str) -> TestResult<()> {
    assert_eq!(
        f.request("DELETE", "/api/v1/devices", Some(&f.stranger), true, None)
            .await?
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        f.request("GET", device_path, Some(&f.owner), false, None)
            .await?
            .0,
        StatusCode::OK
    );
    assert_eq!(
        f.request("DELETE", "/api/v1/devices", Some(&f.owner), true, None)
            .await?
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        f.request("GET", device_path, Some(&f.owner), false, None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    Ok(())
}

async fn check_control(f: &Fixture, path: &str) -> TestResult<()> {
    let control = format!("{path}/control");
    let read = async || f.request("GET", path, Some(&f.owner), false, None).await;
    let (_, initial) = read().await?;
    assert_eq!(initial["control_enabled"], true);
    assert!(initial["connection_generation"].is_string());
    for (account, csrf, enabled, expected) in [
        (&f.owner, false, false, StatusCode::FORBIDDEN),
        (&f.stranger, true, false, StatusCode::NOT_FOUND),
        (&f.owner, true, false, StatusCode::NO_CONTENT),
        (&f.owner, true, false, StatusCode::NO_CONTENT),
        (&f.owner, true, true, StatusCode::NO_CONTENT),
    ] {
        let body = json!({"enabled":enabled});
        let (status, _) = f
            .request("PUT", &control, Some(account), csrf, Some(body))
            .await?;
        assert_eq!(status, expected);
        let (_, view) = read().await?;
        assert_eq!(view["connectivity"], "online");
        assert_eq!(
            view["connection_generation"],
            initial["connection_generation"]
        );
        assert_eq!(view["control_enabled"], enabled || !status.is_success());
        if view["control_enabled"] == false {
            assert_eq!(
                view["capabilities"],
                json!({"terminal":false,"files":false,"http_proxy":false})
            );
        } else {
            assert_eq!(view["capabilities"], initial["capabilities"]);
        }
    }
    Ok(())
}

async fn wait_online(f: &Fixture, path: &str, session: &CreatedSession) -> TestResult<()> {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let (status, view) = f.request("GET", path, Some(session), false, None).await?;
            if status == StatusCode::OK && view["connectivity"] == "online" {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await?
}

#[tokio::test]
#[ignore = "requires a freshly built native client specified by RDC_E2E_CLIENT_BINARY"]
async fn online_pairing_transfers_device_without_parallel_account_access() -> TestResult<()> {
    use rdc_server_application::registry::{Administrator, RegistryError};
    use rdc_server_domain::DeviceUuid;
    let source = PathBuf::from(std::env::var("RDC_E2E_CLIENT_BINARY")?);
    let directory = tempfile::tempdir()?;
    let binary = directory.path().join(if cfg!(windows) {
        "remote-device-commander.exe"
    } else {
        "remote-device-commander"
    });
    fs::copy(source, &binary)?;
    fs::create_dir(directory.path().join("launch-work"))?;
    let f = fixture(directory.path()).await?;
    let mut client = start_client_with_mode(directory.path(), &binary, &f.origin, &[], false)?;
    let (pairing, code) = offer(directory.path(), &mut client).await?;
    let path = approve(&f, &pairing, &code).await?;
    wait_online(&f, &path, &f.owner).await?;
    let profile = directory
        .path()
        .join("remote-device-commander-data/device.json");
    let identity = fs::read(&profile)?;
    let other = PrincipalRef::new("fixture".into(), "stranger".into())?;
    let device_uuid = DeviceUuid::new(path.rsplit('/').next().ok_or("missing device")?.parse()?)?;
    let administrator =
        Administrator::verified(PrincipalRef::new("fixture".into(), "admin".into())?);
    assert_eq!(
        f.commands
            .grant(&administrator, &other, device_uuid, true)
            .await,
        Err(RegistryError::Conflict)
    );
    assert_eq!(
        f.request("GET", &path, Some(&f.stranger), false, None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    drop(client);
    let mut occupied =
        start_client_with_mode(directory.path(), &binary, &f.origin, &["--pair"], false)?;
    assert!(wait_success(&mut occupied).await.is_err());
    assert!(
        occupied
            .0
            .try_wait()?
            .is_some_and(|status| !status.success())
    );
    assert!(!fs::read_to_string(directory.path().join("client.log"))?.contains("#confirm="));
    assert_eq!(
        f.request("DELETE", &path, Some(&f.owner), true, None)
            .await?
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        f.request("GET", &path, Some(&f.owner), false, None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    let mut relinked =
        start_client_with_mode(directory.path(), &binary, &f.origin, &["--pair"], false)?;
    let (pairing, code) = offer(directory.path(), &mut relinked).await?;
    assert_eq!(approve_as(&f, &pairing, &code, &f.stranger).await?, path);
    wait_online(&f, &path, &f.stranger).await?;
    assert_eq!(
        f.request("GET", &path, Some(&f.owner), false, None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        f.request("DELETE", "/api/v1/devices", Some(&f.owner), true, None)
            .await?
            .0,
        StatusCode::NO_CONTENT
    );
    wait_online(&f, &path, &f.stranger).await?;
    assert_eq!(fs::read(&profile)?, identity);
    assert!(relinked.0.try_wait()?.is_none());
    assert_eq!(
        f.request("DELETE", "/api/v1/devices", Some(&f.stranger), true, None)
            .await?
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        f.request("GET", &path, Some(&f.stranger), false, None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(fs::read(&profile)?, identity);
    Ok(())
}

#[tokio::test]
#[ignore = "requires a freshly built native client specified by RDC_E2E_CLIENT_BINARY"]
async fn temporary_pairing_disappears_after_disconnect() -> TestResult<()> {
    let source = PathBuf::from(std::env::var("RDC_E2E_CLIENT_BINARY")?);
    let directory = tempfile::tempdir()?;
    let binary = directory.path().join(if cfg!(windows) {
        "remote-device-commander.exe"
    } else {
        "remote-device-commander"
    });
    fs::copy(source, &binary)?;
    fs::create_dir(directory.path().join("launch-work"))?;
    let f = fixture(directory.path()).await?;
    let mut client = start_client_with_mode(
        directory.path(),
        &binary,
        &f.origin,
        &["--temporary"],
        false,
    )?;
    let (pairing, code) = offer(directory.path(), &mut client).await?;
    let (_, preview) = f
        .request(
            "GET",
            &format!("/api/v1/pairings/{pairing}"),
            Some(&f.owner),
            false,
            None,
        )
        .await?;
    assert_eq!(preview["temporary"], true);
    let path = approve(&f, &pairing, &code).await?;
    wait_online(&f, &path, &f.owner).await?;
    assert!(client.0.try_wait()?.is_none());
    drop(client);
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let (status, _) = f.request("GET", &path, Some(&f.owner), false, None).await?;
            if status == StatusCode::NOT_FOUND {
                return Ok::<(), Box<dyn std::error::Error>>(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await??;
    let (_, inventory) = f
        .request("GET", "/api/v1/devices", Some(&f.owner), false, None)
        .await?;
    assert_eq!(inventory["items"], json!([]));
    Ok(())
}

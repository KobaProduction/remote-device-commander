//! Isolated local UI backend. Not compiled without the explicit local-ui-dev feature.
//! Only loopback is bound; no external identity provider or real device is contacted.
use axum::{
    Json, Router,
    http::{HeaderValue, Request},
    middleware::{self, Next},
    response::Response,
    routing::get,
};
use rdc_server_adapters::{
    browser_http::BrowserAccess,
    browser_sessions::BrowserSessions,
    http::{HttpState, router},
    live_routes::{LiveRoutes, SystemClock},
    persistence::SeaRegistry,
};
use rdc_server_application::{
    AccessGrantRepository, Capabilities, DeviceRegistry, Inventory, OperatingSystem, PortFuture,
    activity::{ActivityRepository, OperationKind, OperationOutcome, OperationRecord},
    pairing::PendingPairing,
    registry::{Administrator, Enrollment, RegistryCommands, RouteRevoker},
    routing::{ConnectionOffer, ConnectionStore, VerifiedDevice},
};
use rdc_server_domain::{
    DeviceUuid, KeyFingerprint, PrincipalRef,
    route::{DeviceBootUuid, ServerEpochUuid},
};
use serde_json::{Value, json};
use std::{
    error::Error,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::net::TcpListener;

struct NoRoutes;
impl RouteRevoker for NoRoutes {
    fn revoke(&self, _: DeviceUuid) -> PortFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}
async fn seed_activity(
    store: &SeaRegistry,
    owner: &PrincipalRef,
    id: DeviceUuid,
    n: u8,
) -> Result<(), Box<dyn Error>> {
    if n == 4 {
        return Ok(());
    }
    store
        .append(
            owner,
            OperationRecord {
                operation: if n == 3 {
                    OperationKind::UploadFile
                } else {
                    OperationKind::ListSessions
                },
                device_uuid: Some(id),
                outcome: if n == 3 {
                    OperationOutcome::Error
                } else {
                    OperationOutcome::Ok
                },
                duration_ms: u64::from(n) * 13,
            },
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
    Ok(())
}
type Scenario = (
    u8,
    &'static str,
    OperatingSystem,
    &'static str,
    &'static str,
    Option<&'static str>,
    bool,
);
fn scenarios() -> [Scenario; 6] {
    [
        (
            1u8,
            "Office workstation – development and remote operations",
            OperatingSystem::Linux,
            "x86_64",
            "nightly",
            Some("0.1.41"),
            true,
        ),
        (
            2,
            "Development laptop",
            OperatingSystem::Windows,
            "x86_64",
            "stable",
            Some("0.1.36"),
            true,
        ),
        (
            3,
            "ARM edge node",
            OperatingSystem::Linux,
            "aarch64",
            "nightly",
            Some("0.1.41"),
            false,
        ),
        (
            4,
            "Legacy Windows host with a very long descriptive device name",
            OperatingSystem::Windows,
            "x86_64",
            "",
            None,
            true,
        ),
        (
            5,
            "Build server",
            OperatingSystem::Linux,
            "x86_64",
            "stable",
            Some("0.1.12"),
            false,
        ),
        (
            6,
            "Suspended test device",
            OperatingSystem::Linux,
            "x86_64",
            "nightly",
            Some("0.1.40"),
            true,
        ),
    ]
}
async fn seed(store: Arc<SeaRegistry>, owner: &PrincipalRef) -> Result<(), Box<dyn Error>> {
    let commands = RegistryCommands::new(store.clone(), Arc::new(NoRoutes));
    for (n, label, os, arch, channel, version, control_enabled) in scenarios() {
        let id = DeviceUuid::new(uuid::Uuid::from_u128(
            0x1000_0000_0000_4000_8000_0000_0000_0000_u128 + u128::from(n),
        ))?;
        let now = Instant::now();
        let mut pending = PendingPairing::new(
            Enrollment {
                device_uuid: id,
                label: label.into(),
                key: KeyFingerprint::new([n; 32]),
                csr_sha256: [n; 32],
                os,
                architecture: arch.into(),
                temporary: false,
            },
            now + Duration::from_mins(1),
        );
        pending
            .claim(owner.clone(), now)
            .map_err(|e| format!("{e:?}"))?;
        let confirmed = pending.confirm(owner, now).map_err(|e| format!("{e:?}"))?;
        commands
            .complete_pairing(confirmed)
            .await
            .map_err(|e| format!("{e:?}"))?;
        if let Some(version) = version {
            store
                .record_client_version(id, version, channel)
                .await
                .map_err(|e| format!("{e:?}"))?;
        }
        if !control_enabled {
            store
                .set_control(owner, id, false)
                .await
                .map_err(|e| format!("{e:?}"))?;
        }
        if n == 6 {
            let administrator = Administrator::verified(PrincipalRef::new(
                "https://rdc-local.invalid".into(),
                "demo-admin".into(),
            )?);
            commands
                .suspend(&administrator, id)
                .await
                .map_err(|e| format!("{e:?}"))?;
        }
        seed_activity(&store, owner, id, n).await?;
    }
    Ok(())
}
async fn add_local_cookie(
    mut request: Request<axum::body::Body>,
    next: Next,
    cookie: HeaderValue,
) -> Response {
    request
        .headers_mut()
        .insert(axum::http::header::COOKIE, cookie);
    next.run(request).await
}
#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let database = format!(
        "sqlite://{}?mode=rwc",
        directory.path().join("local-ui.db").display()
    );
    let store = Arc::new(
        SeaRegistry::connect_with_key(&database, &"a".repeat(64))
            .await
            .map_err(|e| format!("{e:?}"))?,
    );
    let owner = PrincipalRef::new("https://rdc-local.invalid".into(), "demo-owner".into())?;
    seed(store.clone(), &owner).await?;
    let sessions = Arc::new(BrowserSessions::new(Arc::new(SystemClock::default()), 4));
    let session = sessions
        .create(owner, Some("Local demo".into()), u64::MAX)
        .map_err(|e| format!("{e:?}"))?;
    let csrf = session.view.csrf_token.clone();
    let cookie = HeaderValue::from_str(&format!("__Host-rdc_session={}", session.cookie_value))?;
    let routes = Arc::new(LiveRoutes::new(
        ServerEpochUuid::new(uuid::Uuid::new_v4())?,
        store.clone(),
    ));
    // Simulated connection projections for visual scenarios only. No WSS clients exist.
    for (n, capabilities) in [
        (
            1u8,
            Capabilities {
                terminal: true,
                files: true,
                http_proxy: false,
            },
        ),
        (
            3u8,
            Capabilities {
                terminal: true,
                files: false,
                http_proxy: false,
            },
        ),
    ] {
        let id = DeviceUuid::new(uuid::Uuid::from_u128(
            0x1000_0000_0000_4000_8000_0000_0000_0000_u128 + u128::from(n),
        ))?;
        let record = store
            .get(id)
            .await
            .map_err(|e| format!("{e:?}"))?
            .ok_or("missing scenario registration")?;
        routes
            .accept(
                VerifiedDevice {
                    device_uuid: id,
                    key: record.registration.key(),
                    expires_unix_ms: u64::MAX,
                },
                record.registration.revision(),
                ConnectionOffer {
                    boot_uuid: DeviceBootUuid::new(uuid::Uuid::new_v4())?,
                    capabilities,
                },
                u64::try_from(
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)?
                        .as_millis(),
                )?,
                0,
            )
            .await
            .map_err(|e| format!("{e:?}"))?;
    }
    let inventory = Arc::new(Inventory::new(store.clone(), store.clone(), routes));
    let browser = Arc::new(BrowserAccess::new(
        sessions,
        "http://server-mcp-hand:5197".into(),
    ));
    let (api, _) = router(
        HttpState::new(inventory, None)
            .with_browser(browser)
            .with_activity(Some(store.clone())),
    );
    let api = api.layer(middleware::from_fn(move |request, next| {
        add_local_cookie(request, next, cookie.clone())
    }));
    let session_data: Value = json!({
        "issuer": "https://rdc-local.invalid",
        "subject": "demo-owner",
        "display_name": "Local demo",
        "csrf_token": csrf,
    });
    let app = Router::new().merge(api).route(
        "/auth/me",
        get(move || async move { Json(session_data.clone()) }),
    );
    let listener = TcpListener::bind("127.0.0.1:19030").await?;
    println!(
        "RDC local UI API listening at http://127.0.0.1:19030 (synthetic devices, isolated SQLite)"
    );
    axum::serve(listener, app).await?;
    Ok(())
}

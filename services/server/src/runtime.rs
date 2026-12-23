//! Runtime composition of registry, telemetry, management HTTP and authenticated devices.
use rdc_server_adapters::{
    browser_http, browser_sessions,
    device_gateway::DeviceCommandGateway,
    device_transport::{
        DataChannelAdmissions, TransportPolicy, TransportState, serve_grpc, serve_wss,
        tls_config_from_pem,
    },
    file_gateway::DataDownloadGateway,
    http::{HttpState, ServiceCredential, router},
    live_routes::{LiveRoutes, SystemClock},
    mcp,
    memory::MemoryStore,
    oidc,
    pairing::PairingHub,
    persistence::SeaRegistry,
    proxy_gateway::ProxyGateway,
    telemetry::Telemetry,
};
use rdc_server_application::{
    AccessGrantRepository, DeviceRegistry, Inventory,
    activity::ActivityRepository,
    control::TerminalControl,
    data_channel::DataChannelPolicy,
    files::FileControl,
    proxy::ProxyControl,
    registry::{RegistryCommands, RegistryStore},
    routing::ConnectionLifecycle,
    terminals::TerminalQueries,
};
use rdc_server_domain::{PrincipalRef, route::ServerEpochUuid};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
type Error = Box<dyn std::error::Error>;

/// Read resource/idle bounds once at server startup. Never silently accept
/// invalid values or use mismatched fixed timeouts in separate adapters.
fn configured_data_policy() -> Result<DataChannelPolicy, Error> {
    fn duration_env(name: &str, default: Duration, maximum_secs: u64) -> Result<Duration, Error> {
        match std::env::var(name) {
            Ok(value) => {
                let seconds = value
                    .parse::<u64>()
                    .map_err(|_| format!("{name} must contain seconds as a positive integer"))?;
                if !(1..=maximum_secs).contains(&seconds) {
                    return Err(
                        format!("{name} must be between 1 and {maximum_secs} seconds").into(),
                    );
                }
                Ok(Duration::from_secs(seconds))
            }
            Err(std::env::VarError::NotPresent) => Ok(default),
            Err(error) => Err(format!("{name} is invalid: {error}").into()),
        }
    }
    let mut policy = DataChannelPolicy::default();
    policy.attach_timeout =
        duration_env("RDC_DATA_ATTACH_TIMEOUT_SECS", policy.attach_timeout, 60)?;
    policy.file_progress_timeout = duration_env(
        "RDC_FILE_STALL_TIMEOUT_SECS",
        policy.file_progress_timeout,
        3600,
    )?;
    policy.proxy_warm_timeout = duration_env(
        "RDC_PROXY_IDLE_TIMEOUT_SECS",
        policy.proxy_warm_timeout,
        3600,
    )?;
    policy.http_stream_timeout = duration_env(
        "RDC_HTTP_STREAM_TIMEOUT_SECS",
        policy.http_stream_timeout,
        3600,
    )?;
    policy.close_grace = duration_env("RDC_DATA_CLOSE_GRACE_SECS", policy.close_grace, 60)?;
    policy
        .validate()
        .map_err(|error| format!("invalid data channel policy: {error:?}").into())
}

fn configured_data_admissions() -> Result<Arc<DataChannelAdmissions>, Error> {
    let policy = configured_data_policy()?;
    Ok(Arc::new(
        DataChannelAdmissions::with_policy(policy)
            .map_err(|error| format!("invalid auxiliary channel policy: {error:?}"))?,
    ))
}

async fn spawn_device_listeners(
    ephemeral: bool,
    state: Arc<TransportState>,
    shutdown: &CancellationToken,
    tasks: &mut tokio::task::JoinSet<Result<(), String>>,
) -> Result<(), Error> {
    if ephemeral {
        return Ok(());
    }
    // Only the internal Nginx reverse proxy may reach raw WSS. Coolify
    // terminates HTTPS at the edge; device key possession is checked by WSS.
    let wss = tokio::net::TcpListener::bind(device_bind("RDC_DEVICE_WSS_BIND", "127.0.0.1:9032")?)
        .await?;
    if !wss.local_addr()?.ip().is_loopback() {
        return Err("device WSS must remain loopback-bound behind Coolify".into());
    }
    eprintln!(
        "rdc-server device proof-of-possession WSS on {}",
        wss.local_addr()?
    );
    let wss_shutdown = shutdown.clone();
    let wss_state = Arc::clone(&state);
    tasks.spawn(async move {
        serve_wss(wss, wss_state, wss_shutdown)
            .await
            .map_err(|error| format!("{error:?}"))
    });

    // Legacy gRPC is opt-in and maintains its independent mTLS requirement.
    // It is not part of the Coolify WSS deployment and never supplies WSS identity.
    let tls_values = [
        std::env::var("RDC_TLS_CERT_FILE").ok(),
        std::env::var("RDC_TLS_KEY_FILE").ok(),
        std::env::var("RDC_DEVICE_CA_FILE").ok(),
    ];
    if tls_values.iter().all(Option::is_none) {
        return Ok(());
    }
    let [Some(cert), Some(key), Some(ca)] = tls_values else {
        return Err("legacy gRPC requires all TLS certificate, key and device CA inputs".into());
    };
    let cert = std::fs::read(cert)?;
    let key = std::fs::read(key)?;
    let ca = std::fs::read(ca)?;
    let grpc_tls = tls_config_from_pem(&ca, &cert, &key, b"h2")
        .map_err(|error| format!("legacy gRPC TLS configuration rejected: {error:?}"))?;
    let grpc =
        tokio::net::TcpListener::bind(device_bind("RDC_DEVICE_GRPC_BIND", "127.0.0.1:9031")?)
            .await?;
    let grpc_shutdown = shutdown.clone();
    tasks.spawn(async move {
        serve_grpc(grpc, grpc_tls, state, grpc_shutdown)
            .await
            .map_err(|error| format!("{error:?}"))
    });
    Ok(())
}

// Keep the server network namespace alive while the identity provider starts.
// Only discovery is safe to repeat here, never a login or token exchange.
async fn discover_oidc<T, F: Future<Output = Result<T, oidc::OidcError>>>(
    mut connect: impl FnMut() -> F,
    mut wait: impl AsyncFnMut(Duration),
) -> Result<T, oidc::OidcError> {
    let mut delay = Duration::from_secs(1);
    loop {
        match connect().await {
            Err(oidc::OidcError::ProviderUnavailable) => {
                eprintln!("rdc-server: OIDC discovery unavailable, retrying in {delay:?}");
                wait(delay).await;
                delay = (delay * 2).min(Duration::from_secs(30));
            }
            result => return result,
        }
    }
}

async fn configured_browser(
    clock: Arc<SystemClock>,
    config: Option<oidc::OidcConfig>,
) -> Result<Option<Arc<browser_http::BrowserAuth>>, Error> {
    let Some(config) = config else {
        return Ok(None);
    };
    let flow = Arc::new(
        discover_oidc(
            || oidc::OidcFlow::connect(config.clone()),
            tokio::time::sleep,
        )
        .await
        .map_err(|error| format!("OIDC provider discovery failed: {error:?}"))?,
    );
    Ok(Some(Arc::new(browser_http::BrowserAuth::new(
        Arc::new(browser_sessions::BrowserSessions::new(clock, 512)),
        flow,
    ))))
}

struct RegistryPorts {
    guidance: Option<Arc<SeaRegistry>>,
    devices: Arc<dyn DeviceRegistry>,
    access: Arc<dyn AccessGrantRepository>,
    commands: Option<Arc<dyn RegistryStore>>,
    activity: Option<Arc<dyn ActivityRepository>>,
}

async fn configured_registry(ephemeral: bool) -> Result<RegistryPorts, Error> {
    if ephemeral {
        let store = Arc::new(MemoryStore::default());
        Ok(RegistryPorts {
            devices: store.clone(),
            access: store,
            commands: None,
            guidance: None,
            activity: None,
        })
    } else {
        let store = Arc::new(
            SeaRegistry::connect(&crate::administration::database_url()?)
                .await
                .map_err(|error| format!("registry unavailable: {error:?}"))?,
        );
        // A temporary connection belongs to exactly one server runtime.
        // Never revive leases after a server restart.
        store
            .retire_all_temporary()
            .await
            .map_err(|error| format!("temporary registration retirement failed: {error:?}"))?;
        Ok(RegistryPorts {
            devices: store.clone(),
            access: store.clone(),
            commands: Some(store.clone()),
            guidance: Some(store.clone()),
            activity: Some(store),
        })
    }
}

fn local_mcp_allowed(config: Option<&oidc::OidcConfig>) -> bool {
    config.is_none() && std::env::var_os("SERVICE_URL_SERVER").is_none_or(|value| value.is_empty())
}

fn configured_pairing(
    commands: Option<Arc<dyn RegistryStore>>,
    registry: Arc<dyn DeviceRegistry>,
    routes: Arc<LiveRoutes>,
    browser_enabled: bool,
) -> Option<Arc<PairingHub>> {
    commands.map(|store| {
        PairingHub::new(
            registry,
            Arc::new(RegistryCommands::new(store, routes)),
            browser_enabled,
        )
    })
}

async fn initialize_telemetry() -> Result<Telemetry, Error> {
    let telemetry = tokio::task::spawn_blocking(Telemetry::from_environment)
        .await?
        .map_err(|e| e.to_string())?;
    telemetry.install().map_err(|e| e.to_string())?;
    Ok(telemetry)
}

fn validate_management_bind(bind: SocketAddr) -> Result<(), Error> {
    if !bind.ip().is_loopback() {
        return Err(
            "management HTTP requires loopback until configured HTTPS BFF is enabled".into(),
        );
    }
    Ok(())
}

pub async fn serve(bind: SocketAddr, ephemeral: bool) -> Result<(), Error> {
    validate_management_bind(bind)?;
    let telemetry = initialize_telemetry().await?;
    let credential = credential()?;
    let RegistryPorts {
        guidance,
        devices: registry,
        access,
        commands,
        activity,
    } = configured_registry(ephemeral).await?;
    let routes = Arc::new(LiveRoutes::new(
        ServerEpochUuid::new(uuid::Uuid::new_v4())?,
        registry.clone(),
    ));
    let clock = Arc::new(SystemClock::default());
    let lifecycle = Arc::new(ConnectionLifecycle::new(
        registry.clone(),
        routes.clone(),
        clock.clone(),
    ));
    let inventory = Arc::new(Inventory::new(
        registry.clone(),
        access.clone(),
        routes.clone(),
    ));
    let gateway = Arc::new(DeviceCommandGateway::new(routes.clone()));
    let data = configured_data_admissions()?;
    let files = Arc::new(FileControl::new(
        inventory.clone(),
        routes.clone(),
        Arc::new(DataDownloadGateway::new(
            gateway.clone(),
            data.clone(),
            access.clone(),
        )),
    ));
    let proxy = Arc::new(ProxyControl::new(
        inventory.clone(),
        routes.clone(),
        Arc::new(ProxyGateway::new(gateway.clone(), data.clone(), access)),
    ));
    let terminals = Arc::new(TerminalQueries::new(
        inventory.clone(),
        routes.clone(),
        gateway.clone(),
    ));
    let control = Arc::new(TerminalControl::new(
        inventory.clone(),
        routes.clone(),
        gateway.clone(),
    ));
    let oidc_config = oidc::OidcConfig::from_environment()?;
    let mcp_oauth = mcp::McpOAuth::from_environment(oidc_config.as_ref())?;
    // The local technical principal is available only in standalone mode.
    // A configured public origin never enables it as an OAuth fallback.
    let standalone_mcp = local_mcp_allowed(oidc_config.as_ref());
    let browser = tokio::select! {
        result = configured_browser(clock, oidc_config) => result?,
        signal = shutdown_signal() => return Ok(signal?),
    };
    let pairing = configured_pairing(
        commands,
        registry.clone(),
        routes.clone(),
        browser.is_some(),
    );
    let transport = TransportState::with_device_limits(
        lifecycle,
        routes,
        gateway,
        TransportPolicy::default(),
        data,
        pairing.clone(),
        Some(registry),
    );
    let state = HttpState::new(inventory.clone(), credential.clone())
        .with_terminals(terminals)
        .with_proxy(proxy.clone())
        .with_optional_browser(browser.as_ref().map(|auth| auth.access()))
        .with_pairing(pairing.clone())
        .with_activity(activity.clone());
    let (app, _) = router(state);
    let app = browser_http::mount_optional(app, browser);
    let app = match (mcp_oauth, credential.filter(|_| standalone_mcp)) {
        (Some(auth), _) => mcp::mount_oauth(app, inventory, control, files, proxy, auth, activity),
        (None, Some(credential)) => mcp::mount(
            app,
            inventory,
            control,
            files,
            proxy,
            Arc::new(credential),
            activity,
        ),
        _ => app,
    };
    let app = rdc_server_adapters::http::with_guidance(app, guidance);
    let app = rdc_server_adapters::telemetry::instrument_http(app);
    run_listeners(bind, ephemeral, app, transport, telemetry).await
}

#[cfg(unix)]
async fn shutdown_signal() -> std::io::Result<()> {
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        result = tokio::signal::ctrl_c() => result,
        _ = terminate.recv() => Ok(()),
    }
}

#[cfg(not(unix))]
async fn shutdown_signal() -> std::io::Result<()> {
    tokio::signal::ctrl_c().await
}

async fn run_listeners(
    bind: SocketAddr,
    ephemeral: bool,
    app: rdc_server_adapters::HttpRouter,
    transport: Arc<TransportState>,
    telemetry: Telemetry,
) -> Result<(), Error> {
    let listener = tokio::net::TcpListener::bind(bind).await?;
    eprintln!(
        "rdc-server management listening on {}; authentication required",
        listener.local_addr()?
    );
    let shutdown = CancellationToken::new();
    let mut tasks = tokio::task::JoinSet::new();
    let http_shutdown = shutdown.clone();
    tasks.spawn(async move {
        rdc_server_adapters::serve_http_until(listener, app, http_shutdown)
            .await
            .map_err(|e| e.to_string())
    });
    spawn_device_listeners(ephemeral, transport, &shutdown, &mut tasks).await?;
    let result = tokio::select! {
        signal=shutdown_signal()=>signal.map_err(|e|e.to_string()),
        result=tasks.join_next()=>match result {Some(Ok(result))=>result,Some(Err(error))=>Err(error.to_string()),None=>Ok(())},
    };
    shutdown.cancel();
    let drain = async { while tasks.join_next().await.is_some() {} };
    if tokio::time::timeout(Duration::from_secs(5), drain)
        .await
        .is_err()
    {
        tasks.abort_all();
    }
    // Collector failure must not turn a successful service shutdown into
    // a service failure. Retain the actual listener result and report the
    // incomplete export locally without exposing exporter configuration.
    if !matches!(
        tokio::task::spawn_blocking(move || telemetry.shutdown()).await,
        Ok(Ok(()))
    ) {
        eprintln!("rdc-server: telemetry shutdown incomplete");
    }
    result.map_err(Into::into)
}
fn device_bind(name: &str, default: &str) -> Result<SocketAddr, Error> {
    Ok(std::env::var(name)
        .unwrap_or_else(|_| default.into())
        .parse()?)
}
fn credential() -> Result<Option<ServiceCredential>, Error> {
    let token = rdc_server_adapters::persistence::local_api_token()
        .map_err(|_| "RDC_ENCRYPTION_KEY must be 64 hex characters (32 random bytes)")?;
    // This local API token is an independently derived subkey, not the
    // encryption root or an OIDC credential; never expose the root in HTTP.
    let principal = PrincipalRef::new("rdc-local".into(), "api".into())?;
    Ok(Some(ServiceCredential::new(token, principal)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn oidc_discovery_waits_for_recovery_with_capped_backoff() {
        let mut delays = Vec::new();
        let mut attempts = 0;
        let result = discover_oidc(
            || {
                attempts += 1;
                std::future::ready(if attempts < 8 {
                    Err(oidc::OidcError::ProviderUnavailable)
                } else {
                    Ok(attempts)
                })
            },
            async |delay| delays.push(delay.as_secs()),
        )
        .await;
        assert!(matches!(result, Ok(8)));
        assert_eq!(delays, [1, 2, 4, 8, 16, 30, 30]);
    }

    #[tokio::test]
    async fn oidc_discovery_does_not_retry_other_errors() {
        let result = discover_oidc(
            || std::future::ready(Err::<(), _>(oidc::OidcError::Unauthenticated)),
            async |_| unreachable!("unexpected retry"),
        )
        .await;
        assert!(matches!(result, Err(oidc::OidcError::Unauthenticated)));
    }
}

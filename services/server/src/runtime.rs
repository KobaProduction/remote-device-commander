//! Runtime composition of registry, telemetry, management HTTP and authenticated devices.
use rdc_server_adapters::{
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
    persistence::SeaRegistry,
    proxy_gateway::ProxyGateway,
    telemetry::Telemetry,
};
use rdc_server_application::{
    AccessGrantRepository, DeviceRegistry, Inventory, control::TerminalControl,
    data_channel::DataChannelPolicy, files::FileControl, proxy::ProxyControl,
    routing::ConnectionLifecycle, terminals::TerminalQueries,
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
    lifecycle: Arc<ConnectionLifecycle>,
    routes: Arc<LiveRoutes>,
    gateway: Arc<DeviceCommandGateway>,
    data: Arc<DataChannelAdmissions>,
    shutdown: &CancellationToken,
    tasks: &mut tokio::task::JoinSet<Result<(), String>>,
) -> Result<(), Error> {
    let tls_values = [
        std::env::var("RDC_TLS_CERT_FILE").ok(),
        std::env::var("RDC_TLS_KEY_FILE").ok(),
        std::env::var("RDC_DEVICE_CA_FILE").ok(),
    ];
    if tls_values.iter().any(Option::is_some) {
        if ephemeral {
            return Err("authenticated device listeners require persistent registry".into());
        }
        let [Some(cert), Some(key), Some(ca)] = tls_values else {
            return Err(
                "all of RDC_TLS_CERT_FILE, RDC_TLS_KEY_FILE and RDC_DEVICE_CA_FILE are required"
                    .into(),
            );
        };
        let cert = std::fs::read(cert)?;
        let key = std::fs::read(key)?;
        let ca = std::fs::read(ca)?;
        let grpc_tls = tls_config_from_pem(&ca, &cert, &key, b"h2")
            .map_err(|e| format!("device TLS configuration rejected: {e:?}"))?;
        let wss_tls = tls_config_from_pem(&ca, &cert, &key, b"http/1.1")
            .map_err(|e| format!("device TLS configuration rejected: {e:?}"))?;
        let state =
            TransportState::with_data(lifecycle, routes, gateway, TransportPolicy::default(), data);
        let grpc =
            tokio::net::TcpListener::bind(device_bind("RDC_DEVICE_GRPC_BIND", "127.0.0.1:9031")?)
                .await?;
        let wss =
            tokio::net::TcpListener::bind(device_bind("RDC_DEVICE_WSS_BIND", "127.0.0.1:9032")?)
                .await?;
        eprintln!(
            "rdc-server mTLS device listeners on {} and {}",
            grpc.local_addr()?,
            wss.local_addr()?
        );
        let grpc_state = state.clone();
        let grpc_shutdown = shutdown.clone();
        tasks.spawn(async move {
            serve_grpc(grpc, grpc_tls, grpc_state, grpc_shutdown)
                .await
                .map_err(|e| format!("{e:?}"))
        });
        let wss_shutdown = shutdown.clone();
        tasks.spawn(async move {
            serve_wss(wss, wss_tls, state, wss_shutdown)
                .await
                .map_err(|e| format!("{e:?}"))
        });
    }
    Ok(())
}

pub async fn serve(bind: SocketAddr, ephemeral: bool, trusted_service: bool) -> Result<(), Error> {
    if !bind.ip().is_loopback() {
        return Err(
            "management HTTP requires loopback until configured HTTPS BFF is enabled".into(),
        );
    }
    let telemetry = tokio::task::spawn_blocking(Telemetry::from_environment)
        .await?
        .map_err(|e| e.to_string())?;
    telemetry.install().map_err(|e| e.to_string())?;
    let credential = credential(trusted_service)?;
    let (registry, access): (Arc<dyn DeviceRegistry>, Arc<dyn AccessGrantRepository>) = if ephemeral
    {
        let store = Arc::new(MemoryStore::default());
        (store.clone(), store)
    } else {
        let store = Arc::new(
            SeaRegistry::connect(&crate::administration::database_url()?)
                .await
                .map_err(|e| format!("registry unavailable: {e:?}"))?,
        );
        (store.clone(), store)
    };
    let routes = Arc::new(LiveRoutes::new(ServerEpochUuid::new(uuid::Uuid::new_v4())?));
    let clock = Arc::new(SystemClock::default());
    let lifecycle = Arc::new(ConnectionLifecycle::new(
        registry.clone(),
        routes.clone(),
        clock,
    ));
    let inventory = Arc::new(Inventory::new(registry, access.clone(), routes.clone()));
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
    let state = HttpState::new(inventory.clone(), credential.clone())
        .with_terminals(terminals)
        .with_proxy(proxy.clone());
    let (app, _) = router(state);
    let app = if let Some(credential) = credential {
        mcp::mount(app, inventory, control, files, proxy, Arc::new(credential))
    } else {
        app
    };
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
    spawn_device_listeners(
        ephemeral, lifecycle, routes, gateway, data, &shutdown, &mut tasks,
    )
    .await?;
    let result = tokio::select! {
        signal=tokio::signal::ctrl_c()=>signal.map_err(|e|e.to_string()),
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
    tokio::task::spawn_blocking(move || telemetry.shutdown())
        .await?
        .map_err(|e| e.to_string())?;
    result.map_err(Into::into)
}
fn device_bind(name: &str, default: &str) -> Result<SocketAddr, Error> {
    Ok(std::env::var(name)
        .unwrap_or_else(|_| default.into())
        .parse()?)
}
fn credential(enabled: bool) -> Result<Option<ServiceCredential>, Error> {
    if !enabled {
        return Ok(None);
    }
    let token = std::env::var("RDC_SERVICE_TOKEN").map_err(|_| "RDC_SERVICE_TOKEN is required")?;
    let issuer =
        std::env::var("RDC_SERVICE_ISSUER").map_err(|_| "RDC_SERVICE_ISSUER is required")?;
    let subject =
        std::env::var("RDC_SERVICE_SUBJECT").map_err(|_| "RDC_SERVICE_SUBJECT is required")?;
    Ok(Some(ServiceCredential::new(
        token,
        PrincipalRef::new(issuer, subject)?,
    )?))
}

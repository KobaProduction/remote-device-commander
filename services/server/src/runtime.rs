//! Runtime composition of registry, telemetry, management HTTP and authenticated devices.
use rdc_server_adapters::{
    device_gateway::HeartbeatGateway,
    device_transport::{
        TransportPolicy, TransportState, serve_grpc, serve_wss, tls_config_from_pem,
    },
    http::{HttpState, ServiceCredential, router},
    live_routes::{LiveRoutes, SystemClock},
    memory::MemoryStore,
    persistence::SeaRegistry,
    telemetry::Telemetry,
};
use rdc_server_application::{
    AccessGrantRepository, DeviceRegistry, Inventory, routing::ConnectionLifecycle,
};
use rdc_server_domain::{PrincipalRef, route::ServerEpochUuid};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
type Error = Box<dyn std::error::Error>;

async fn spawn_device_listeners(
    ephemeral: bool,
    lifecycle: Arc<ConnectionLifecycle>,
    routes: Arc<LiveRoutes>,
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
        let state = TransportState::new(
            lifecycle,
            routes,
            Arc::new(HeartbeatGateway),
            TransportPolicy::default(),
        );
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
    let inventory = Arc::new(Inventory::new(registry, access, routes.clone()));
    let (app, _) = router(HttpState::new(inventory, credential));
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
    spawn_device_listeners(ephemeral, lifecycle, routes, &shutdown, &mut tasks).await?;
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

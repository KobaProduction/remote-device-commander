//! Server presentation and infrastructure implementations.
pub mod browser_http;
pub mod browser_sessions;
pub mod device_gateway;
pub mod device_transport;
pub mod enrollment;
pub mod file_gateway;
mod guidance;
pub mod http;
pub mod live_routes;
pub mod mcp;
pub mod memory;
pub mod oidc;
pub mod pairing;
pub mod persistence;
pub mod proxy_gateway;
pub mod telemetry;
#[cfg(test)]
mod test_https;

/// Concrete HTTP router for runtime composition.
pub type HttpRouter = axum::Router;

/// Runs the real HTTP listener with orderly process shutdown.
///
/// # Errors
/// Returns listener/server failures.
/// Runs management HTTP until runtime cancellation.
///
/// # Errors
/// Returns listener/server failures.
pub async fn serve_http_until(
    listener: tokio::net::TcpListener,
    app: HttpRouter,
    shutdown: tokio_util::sync::CancellationToken,
) -> Result<(), std::io::Error> {
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown.cancelled_owned())
        .await
}

/// Runs the management listener until an orderly process shutdown.
///
/// # Errors
/// Returns listener/server failures.
pub async fn serve_http(
    listener: tokio::net::TcpListener,
    app: HttpRouter,
) -> Result<(), std::io::Error> {
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
}

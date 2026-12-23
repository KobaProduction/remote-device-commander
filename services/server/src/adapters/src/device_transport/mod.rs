//! Device transports share validated Protobuf and one registry-backed lifecycle.
//! Coolify WSS authenticates a signed application challenge; optional legacy gRPC uses mTLS.
mod auth;
mod data;
#[cfg(test)]
mod fixture;
mod grpc;
mod pairing;
mod policy;
mod session;
mod tls;
mod wss;

pub(crate) use data::CHUNK_BYTES;
pub use data::DataChannelAdmissions;
pub use grpc::serve_grpc;
pub use tls::tls_config_from_pem;
pub use wss::serve_wss;

use crate::live_routes::LiveRoutes;
use rdc_protocol_wire::v1;
use rdc_server_application::DeviceRegistry;
use rdc_server_application::routing::{ConnectionLease, ConnectionLifecycle};
use std::{future::Future, pin::Pin, sync::Arc};
use tokio::sync::mpsc;

/// Bounded non-secret transport failures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportError {
    /// Credential or current registry state is not approved.
    Unauthenticated,
    /// Malformed, mismatched or oversized protocol input.
    InvalidFrame,
    /// Route, peer or infrastructure is unavailable.
    Unavailable,
}
impl std::fmt::Display for TransportError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Unauthenticated => "device authentication rejected",
            Self::InvalidFrame => "device protocol rejected",
            Self::Unavailable => "device channel unavailable",
        })
    }
}
impl std::error::Error for TransportError {}

/// Object-safe adapter handler operation.
pub type HandlerFuture<'a> = Pin<Box<dyn Future<Output = Result<(), TransportError>> + Send + 'a>>;

/// The device gateway handles typed frames independently of either transport.
pub trait FrameHandler: Send + Sync {
    /// Attaches the fully authenticated route and its bounded outbound queue.
    fn attached(
        &self,
        lease: ConnectionLease,
        outgoing: mpsc::Sender<v1::Envelope>,
    ) -> HandlerFuture<'_>;
    /// Receives only structurally valid frames matching the complete current fence.
    fn received(&self, lease: ConnectionLease, frame: v1::Envelope) -> HandlerFuture<'_>;
    /// Detaches only this route; implementations must preserve replacements.
    fn detached(&self, lease: ConnectionLease) -> HandlerFuture<'_>;
}

/// Server-side bounds and actually available gateway capabilities.
#[derive(Clone)]
pub struct TransportPolicy {
    /// Enabled operations; startup policy can only lower a client's offer.
    pub capabilities: v1::Capabilities,
    /// Hard local bounds; negotiation takes the lower offer.
    pub limits: v1::Limits,
}
impl Default for TransportPolicy {
    fn default() -> Self {
        Self {
            capabilities: v1::Capabilities {
                terminal: true,
                files: true,
                http_proxy: true,
                search: false,
                process_admin: false,
                shutdown: false,
            },
            limits: v1::Limits {
                max_envelope_bytes: 1_048_576,
                max_chunk_bytes: 262_144,
                max_terminals: 4,
                max_transfers: 4,
                max_proxy_streams: 4,
                retained_output_bytes: 4_194_304,
            },
        }
    }
}

/// Common gateway dependencies used by both listeners.
pub struct TransportState {
    lifecycle: Arc<ConnectionLifecycle>,
    routes: Arc<LiveRoutes>,
    handler: Arc<dyn FrameHandler>,
    data: Arc<DataChannelAdmissions>,
    policy: TransportPolicy,
    terminal_limits: Option<Arc<dyn DeviceRegistry>>,
    pairing: Option<Arc<crate::pairing::PairingHub>>,
}
impl TransportState {
    /// Composes already configured application and adapter ports.
    #[must_use]
    pub fn new(
        lifecycle: Arc<ConnectionLifecycle>,
        routes: Arc<LiveRoutes>,
        handler: Arc<dyn FrameHandler>,
        policy: TransportPolicy,
    ) -> Arc<Self> {
        Self::with_data(
            lifecycle,
            routes,
            handler,
            policy,
            Arc::new(DataChannelAdmissions::default()),
        )
    }

    /// Share authorization-bound data admission with file/proxy gateways
    /// and the signed-challenge auxiliary WSS listener.
    #[must_use]
    pub fn with_data(
        lifecycle: Arc<ConnectionLifecycle>,
        routes: Arc<LiveRoutes>,
        handler: Arc<dyn FrameHandler>,
        policy: TransportPolicy,
        data: Arc<DataChannelAdmissions>,
    ) -> Arc<Self> {
        Self::with_data_and_pairing(lifecycle, routes, handler, policy, data, None)
    }

    /// Compose the optional pairing hub with independent control/data admission.
    #[must_use]
    pub fn with_data_and_pairing(
        lifecycle: Arc<ConnectionLifecycle>,
        routes: Arc<LiveRoutes>,
        handler: Arc<dyn FrameHandler>,
        policy: TransportPolicy,
        data: Arc<DataChannelAdmissions>,
        pairing: Option<Arc<crate::pairing::PairingHub>>,
    ) -> Arc<Self> {
        Self::with_device_limits(lifecycle, routes, handler, policy, data, pairing, None)
    }

    /// Use the same durable device settings for handshake negotiation.
    #[must_use]
    pub fn with_device_limits(
        lifecycle: Arc<ConnectionLifecycle>,
        routes: Arc<LiveRoutes>,
        handler: Arc<dyn FrameHandler>,
        policy: TransportPolicy,
        data: Arc<DataChannelAdmissions>,
        pairing: Option<Arc<crate::pairing::PairingHub>>,
        terminal_limits: Option<Arc<dyn DeviceRegistry>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            lifecycle,
            routes,
            handler,
            data,
            policy,
            terminal_limits,
            pairing,
        })
    }
}

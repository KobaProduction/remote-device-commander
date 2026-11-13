//! Device frame routing adapter, initially exposing authenticated connectivity only.
use crate::device_transport::{FrameHandler, HandlerFuture, TransportError};
use rdc_protocol_wire::v1;
use rdc_server_application::routing::ConnectionLease;

/// Connectivity-only handler; unsupported resource frames are rejected.
#[derive(Default)]
pub struct HeartbeatGateway;
impl FrameHandler for HeartbeatGateway {
    fn attached(
        &self,
        _lease: ConnectionLease,
        _outgoing: tokio::sync::mpsc::Sender<v1::Envelope>,
    ) -> HandlerFuture<'_> {
        Box::pin(async { Ok(()) })
    }
    fn received(&self, _lease: ConnectionLease, _frame: v1::Envelope) -> HandlerFuture<'_> {
        Box::pin(async { Err(TransportError::InvalidFrame) })
    }
    fn detached(&self, _lease: ConnectionLease) -> HandlerFuture<'_> {
        Box::pin(async { Ok(()) })
    }
}

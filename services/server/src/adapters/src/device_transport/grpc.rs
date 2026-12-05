//! gRPC framing over the same explicit TLS listener and common device session.
use super::{
    TransportError, TransportState,
    session::Session,
    tls::{PeerIdentity, TlsListener},
};
use axum::serve::Listener as _;
use futures_util::{Stream, StreamExt};
use rdc_protocol_wire::v1;
use rustls::ServerConfig;
use std::{pin::Pin, sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::mpsc};
use tokio_util::sync::CancellationToken;
use tonic::{Request, Response, Status};

#[allow(missing_docs, clippy::all, clippy::pedantic)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/rdc.device.v1.rs"));
}
use generated::device_channel_server::{DeviceChannel, DeviceChannelServer};

#[derive(Clone)]
struct Endpoint {
    state: Arc<TransportState>,
    shutdown: CancellationToken,
}

#[tonic::async_trait]
impl DeviceChannel for Endpoint {
    type ConnectStream = Pin<Box<dyn Stream<Item = Result<v1::Envelope, Status>> + Send>>;
    async fn connect(
        &self,
        request: Request<tonic::Streaming<v1::Envelope>>,
    ) -> Result<Response<Self::ConnectStream>, Status> {
        let peer = request
            .extensions()
            .get::<PeerIdentity>()
            .copied()
            .ok_or_else(|| Status::unauthenticated("verified TLS peer required"))?;
        let mut input = request.into_inner();
        let hello = tokio::time::timeout(Duration::from_secs(5), input.message())
            .await
            .map_err(|_| Status::deadline_exceeded("device hello required"))?
            .map_err(|_| Status::invalid_argument("invalid device hello"))?
            .ok_or_else(|| Status::invalid_argument("device hello required"))?;
        let (outgoing, receiver) = mpsc::channel(16);
        let session = Session::attach(peer.0, hello, self.state.clone(), outgoing.clone())
            .await
            .map_err(|_| Status::unauthenticated("device establishment rejected"))?;
        let lease = session.lease;
        let limits = session.decode_limits();
        let state = self.state.clone();
        let shutdown = self.shutdown.clone();
        tokio::spawn(async move {
            let mut session = session;
            let mut tick = tokio::time::interval(Duration::from_secs(5));
            loop {
                let result = tokio::select! {
                    () = shutdown.cancelled() => break,
                    () = outgoing.closed() => break,
                    _ = tick.tick() => session.tick().await,
                    frame = input.message() => match frame {
                        Ok(Some(frame)) => session.received(frame).await,
                        _ => break,
                    },
                };
                if result.is_err() {
                    break;
                }
            }
            session.detached().await;
        });
        let output = tokio_stream::wrappers::ReceiverStream::new(receiver).then(move |frame| {
            let state = state.clone();
            async move {
                if frame.fence.as_ref() != Some(&super::session::fence(lease))
                    || !state.routes.is_current(lease).await.unwrap_or(false)
                    || rdc_protocol_wire::validate_envelope(&frame, limits).is_err()
                {
                    Err(Status::failed_precondition(
                        "device route no longer current",
                    ))
                } else {
                    Ok(frame)
                }
            }
        });
        Ok(Response::new(Box::pin(output)))
    }
}

/// Serve the generated device RPC over an explicit TLS1.3 mutual-auth listener.
///
/// # Errors
/// Returns infrastructure failure; rejected peers cannot establish a route.
pub async fn serve_grpc(
    listener: TcpListener,
    tls: Arc<ServerConfig>,
    state: Arc<TransportState>,
    shutdown: CancellationToken,
) -> Result<(), TransportError> {
    let listener = TlsListener::new(listener, tls);
    let incoming = futures_util::stream::unfold(listener, |mut listener| async move {
        let (io, _) = listener.accept().await;
        Some((Ok::<_, std::io::Error>(io), listener))
    });
    let service = DeviceChannelServer::new(Endpoint {
        state,
        shutdown: shutdown.clone(),
    })
    .max_decoding_message_size(1_048_576)
    .max_encoding_message_size(1_048_576);
    tonic::transport::Server::builder()
        .add_service(service)
        .serve_with_incoming_shutdown(incoming, shutdown.cancelled_owned())
        .await
        .map_err(|_| TransportError::Unavailable)
}

//! Axum-only binary WebSocket transport over the shared authenticated TLS listener.
use super::{
    TransportError, TransportState,
    session::Session,
    tls::{PeerIdentity, TlsListener},
};
use axum::{
    Router,
    extract::{
        ConnectInfo, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use prost::Message as _;
use rdc_protocol_wire::{DecodeLimits, decode_envelope};
use rustls::ServerConfig;
use std::{sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::mpsc};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
struct AppState {
    transport: Arc<TransportState>,
    shutdown: CancellationToken,
}

async fn upgrade(
    ConnectInfo(peer): ConnectInfo<PeerIdentity>,
    State(state): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    // This endpoint is for device credentials, never a browser session endpoint.
    if headers.contains_key(axum::http::header::ORIGIN) {
        return StatusCode::FORBIDDEN.into_response();
    }
    ws.max_message_size(1_048_576)
        .max_frame_size(1_048_576)
        .write_buffer_size(0)
        .max_write_buffer_size(1_049_600)
        .on_upgrade(move |socket| handle(socket, peer, state))
}

async fn send_outgoing(
    socket: &mut WebSocket,
    session: &Session,
    frame: rdc_protocol_wire::v1::Envelope,
) -> Result<(), TransportError> {
    session.checked(&frame)?;
    tokio::time::timeout(
        Duration::from_secs(5),
        socket.send(Message::Binary(frame.encode_to_vec().into())),
    )
    .await
    .map_err(|_| TransportError::Unavailable)?
    .map_err(|_| TransportError::Unavailable)
}

async fn receive_incoming(session: &mut Session, message: Message) -> Result<(), TransportError> {
    match message {
        Message::Binary(bytes) => {
            let frame = decode_envelope(&bytes, DecodeLimits::default())
                .map_err(|_| TransportError::InvalidFrame)?;
            session.received(frame).await
        }
        Message::Ping(_) | Message::Pong(_) => Ok(()),
        _ => Err(TransportError::InvalidFrame),
    }
}

async fn attach_session(
    socket: &mut WebSocket,
    peer: PeerIdentity,
    transport: Arc<TransportState>,
) -> Option<(Session, mpsc::Receiver<rdc_protocol_wire::v1::Envelope>)> {
    let hello = tokio::time::timeout(Duration::from_secs(5), socket.recv()).await;
    let Ok(Some(Ok(Message::Binary(bytes)))) = hello else {
        return None;
    };
    let Ok(hello) = decode_envelope(&bytes, DecodeLimits::default()) else {
        return None;
    };
    let (outgoing, receiver) = mpsc::channel(16);
    let session = Session::attach(peer.0, hello, transport, outgoing)
        .await
        .ok()?;
    Some((session, receiver))
}

async fn drive_session(
    socket: &mut WebSocket,
    session: &mut Session,
    mut receiver: mpsc::Receiver<rdc_protocol_wire::v1::Envelope>,
    shutdown: &CancellationToken,
) {
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    loop {
        let result = tokio::select! {
            () = shutdown.cancelled() => break,
            _ = tick.tick() => session.tick().await,
            frame = receiver.recv() => match frame {
                Some(frame) => send_outgoing(socket, session, frame).await,
                None => break,
            },
            message = socket.recv() => match message {
                Some(Ok(message)) => receive_incoming(session, message).await,
                _ => break,
            },
        };
        if result.is_err() {
            break;
        }
    }
}

async fn handle(mut socket: WebSocket, peer: PeerIdentity, state: AppState) {
    let Some((mut session, receiver)) = attach_session(&mut socket, peer, state.transport).await
    else {
        return;
    };
    drive_session(&mut socket, &mut session, receiver, &state.shutdown).await;
    let _ = tokio::time::timeout(
        Duration::from_millis(500),
        socket.send(Message::Close(None)),
    )
    .await;
    session.detached().await;
}

/// Serve one Protobuf envelope per bounded binary WebSocket message.
///
/// # Errors
/// Returns listener failure; identity comes solely from the verified TLS peer.
pub async fn serve_wss(
    listener: TcpListener,
    tls: Arc<ServerConfig>,
    state: Arc<TransportState>,
    shutdown: CancellationToken,
) -> Result<(), TransportError> {
    let listener = TlsListener::new(listener, tls);
    let app = Router::new()
        .route("/device/v1/connect", get(upgrade))
        .with_state(AppState {
            transport: state,
            shutdown: shutdown.clone(),
        });
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<PeerIdentity>(),
    )
    .with_graceful_shutdown(shutdown.cancelled_owned())
    .await
    .map_err(|_| TransportError::Unavailable)
}

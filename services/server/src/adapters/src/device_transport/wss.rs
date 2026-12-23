//! Axum-only binary WebSocket transport over the shared authenticated TLS listener.
use super::{
    TransportError, TransportState,
    auth::{AuthBudget, authenticate},
    session::Session,
};
use axum::{
    Router,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use prost::Message as _;
use rdc_protocol_wire::auth::AuthPurpose;
use rdc_protocol_wire::{DecodeLimits, decode_data_envelope, decode_envelope, v1};
use rdc_server_application::routing::VerifiedDevice;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    net::TcpListener,
    sync::{Semaphore, mpsc},
};
use tokio_util::sync::CancellationToken;

use crate::telemetry::{ChannelEnd, ChannelKind, ChannelMetrics, OperationMetrics, Outcome};

#[derive(Clone)]
struct AppState {
    transport: Arc<TransportState>,
    shutdown: CancellationToken,
    auth_budget: AuthBudget,
    pairing_budget: Arc<Semaphore>,
    operations: OperationMetrics,
    channels: ChannelMetrics,
}

async fn upgrade(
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
        .on_upgrade(move |socket| handle(socket, state))
}

async fn upgrade_unregister(
    State(state): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if headers.contains_key(axum::http::header::ORIGIN) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(hub) = state.transport.pairing.clone() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(permit) = state.pairing_budget.clone().try_acquire_owned() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    ws.max_message_size(512)
        .max_frame_size(512)
        .on_upgrade(move |mut socket| async move {
            let _permit = permit;
            let _ = tokio::time::timeout(Duration::from_secs(10), async {
                let Ok(peer) =
                    super::auth::prove(&mut socket, &state.auth_budget, AuthPurpose::Unregister)
                        .await
                else {
                    return;
                };
                if hub.unregister(peer).await.is_ok() {
                    let _ = socket.send(Message::Text("unregistered".into())).await;
                }
            })
            .await;
        })
}

async fn upgrade_pairing(
    State(state): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if headers.contains_key(axum::http::header::ORIGIN) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(hub) = state.transport.pairing.clone() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(permit) = state.pairing_budget.clone().try_acquire_owned() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    ws.max_message_size(20_480)
        .max_frame_size(20_480)
        .write_buffer_size(0)
        .max_write_buffer_size(32_768)
        .on_upgrade(move |socket| async move {
            let _permit = permit;
            let _ = state
                .operations
                .observe(
                    "wss",
                    "pairing_exchange",
                    super::pairing::handle(socket, hub, state.auth_budget, state.shutdown),
                    transport_outcome,
                )
                .await;
        })
}

async fn send_outgoing(
    socket: &mut WebSocket,
    session: &Session,
    frame: rdc_protocol_wire::v1::Envelope,
) -> Result<(), TransportError> {
    session.checked(&frame).await?;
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
    peer: VerifiedDevice,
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
    let session = Session::attach(peer, hello, transport, outgoing)
        .await
        .ok()?;
    Some((session, receiver))
}

fn transport_outcome<T>(result: &Result<T, TransportError>) -> Outcome {
    match result {
        Ok(_) => Outcome::Ok,
        Err(TransportError::Unauthenticated) => Outcome::Denied,
        Err(TransportError::InvalidFrame) => Outcome::Rejected,
        Err(TransportError::Unavailable) => Outcome::Error,
    }
}

fn admission_outcome<T>(result: Option<&T>) -> Outcome {
    if result.is_some() {
        Outcome::Ok
    } else {
        Outcome::Rejected
    }
}

fn channel_end(error: TransportError) -> ChannelEnd {
    match error {
        TransportError::Unauthenticated => ChannelEnd::AuthorizationLost,
        TransportError::InvalidFrame => ChannelEnd::InvalidFrame,
        TransportError::Unavailable => ChannelEnd::Unavailable,
    }
}

async fn drive_session(
    socket: &mut WebSocket,
    session: &mut Session,
    mut receiver: mpsc::Receiver<rdc_protocol_wire::v1::Envelope>,
    shutdown: &CancellationToken,
) -> ChannelEnd {
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    loop {
        let result = tokio::select! {
            () = shutdown.cancelled() => return ChannelEnd::Shutdown,
            _ = tick.tick() => session.tick().await,
            frame = receiver.recv() => match frame {
                Some(frame) => send_outgoing(socket, session, frame).await,
                None => return ChannelEnd::RouteClosed,
            },
            message = socket.recv() => match message {
                Some(Ok(Message::Close(_))) | None => return ChannelEnd::PeerClosed,
                Some(Ok(message)) => receive_incoming(session, message).await,
                Some(Err(_)) => return ChannelEnd::SocketError,
            },
        };
        if let Err(error) = result {
            return channel_end(error);
        }
    }
}

async fn handle(mut socket: WebSocket, state: AppState) {
    let Ok(peer) = state
        .operations
        .observe(
            "wss",
            "control_auth",
            authenticate(
                &mut socket,
                &state.transport,
                &state.auth_budget,
                AuthPurpose::Control,
            ),
            transport_outcome,
        )
        .await
    else {
        return;
    };
    let Some((mut session, receiver)) = state
        .operations
        .observe(
            "wss",
            "control_attach",
            attach_session(&mut socket, peer, state.transport),
            |result| admission_outcome(result.as_ref()),
        )
        .await
    else {
        return;
    };
    let channel = state.channels.attached(ChannelKind::Control);
    let end = drive_session(&mut socket, &mut session, receiver, &state.shutdown).await;
    let _ = tokio::time::timeout(
        Duration::from_millis(500),
        socket.send(Message::Close(None)),
    )
    .await;
    session.detached().await;
    channel.close(end);
}

async fn upgrade_data(
    State(state): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    // Device identity is proved in the first binary frames, not by proxy headers.
    if headers.contains_key(axum::http::header::ORIGIN) {
        return StatusCode::FORBIDDEN.into_response();
    }
    ws.max_message_size(1_048_576)
        .max_frame_size(1_048_576)
        .write_buffer_size(0)
        .max_write_buffer_size(1_049_600)
        .on_upgrade(move |socket| handle_data(socket, state))
}

async fn data_session(
    socket: &mut WebSocket,
    peer: VerifiedDevice,
    state: &AppState,
) -> Option<(rdc_server_application::routing::ConnectionLease, v1::Uuid)> {
    let read =
        tokio::time::timeout(state.transport.data.policy().attach_timeout, socket.recv()).await;
    let Ok(Some(Ok(Message::Binary(bytes)))) = read else {
        return None;
    };
    let frame = decode_data_envelope(&bytes, DecodeLimits::default()).ok()?;
    let candidate = state
        .transport
        .data
        .candidate_route(peer, &frame, Instant::now())
        .ok()?;
    if !state.transport.routes.is_current(candidate).await.ok()?
        || state.transport.lifecycle.revalidate(peer).await.is_err()
    {
        return None;
    }
    let lease = state
        .transport
        .data
        .attach(peer, &frame, Instant::now())
        .ok()?;
    if !state.transport.routes.is_current(lease).await.ok()?
        || state.transport.lifecycle.revalidate(peer).await.is_err()
    {
        if let Some(channel) = frame.data_channel_uuid.as_ref() {
            state.transport.data.detach(lease, channel);
        }
        return None;
    }
    let channel = frame.data_channel_uuid?;
    let welcome = v1::DataEnvelope {
        version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
        data_channel_uuid: Some(channel.clone()),
        control_fence: Some(super::session::fence(lease)),
        message_uuid: Some(super::session::wire_uuid(uuid::Uuid::new_v4())),
        payload: Some(v1::data_envelope::Payload::Welcome(
            v1::DataChannelWelcome {
                max_chunk_bytes: 65_536,
                max_streams: 4,
            },
        )),
    };
    if !tokio::time::timeout(
        Duration::from_secs(5),
        socket.send(Message::Binary(welcome.encode_to_vec().into())),
    )
    .await
    .is_ok_and(|value| value.is_ok())
    {
        state.transport.data.detach(lease, &channel);
        return None;
    }
    Some((lease, channel))
}

async fn send_next_upload(
    socket: &mut WebSocket,
    state: &AppState,
    lease: rdc_server_application::routing::ConnectionLease,
    channel: &v1::Uuid,
) -> Result<(), TransportError> {
    if !state
        .transport
        .routes
        .is_current(lease)
        .await
        .map_err(|_| TransportError::Unavailable)?
    {
        return Err(TransportError::Unauthenticated);
    }
    let Some(chunk) = state.transport.data.next_upload_chunk(lease, channel)? else {
        return Ok(());
    };
    let frame = v1::DataEnvelope {
        version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
        data_channel_uuid: Some(channel.clone()),
        control_fence: Some(super::session::fence(lease)),
        message_uuid: Some(super::session::wire_uuid(uuid::Uuid::new_v4())),
        payload: Some(v1::data_envelope::Payload::FileChunk(chunk)),
    };
    tokio::time::timeout(
        Duration::from_secs(5),
        socket.send(Message::Binary(frame.encode_to_vec().into())),
    )
    .await
    .map_err(|_| TransportError::Unavailable)?
    .map_err(|_| TransportError::Unavailable)
}

async fn send_pending_http(
    socket: &mut WebSocket,
    state: &AppState,
    lease: rdc_server_application::routing::ConnectionLease,
    channel: &v1::Uuid,
) -> Result<(), TransportError> {
    if !state
        .transport
        .routes
        .is_current(lease)
        .await
        .map_err(|_| TransportError::Unavailable)?
    {
        return Err(TransportError::Unauthenticated);
    }
    for _ in 0..4 {
        if !state
            .transport
            .routes
            .is_current(lease)
            .await
            .map_err(|_| TransportError::Unavailable)?
        {
            return Err(TransportError::Unauthenticated);
        }
        let Some(request) =
            state
                .transport
                .data
                .next_http_request(lease, channel, Instant::now())?
        else {
            break;
        };
        let frame = v1::DataEnvelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            data_channel_uuid: Some(channel.clone()),
            control_fence: Some(super::session::fence(lease)),
            message_uuid: Some(super::session::wire_uuid(uuid::Uuid::new_v4())),
            payload: Some(v1::data_envelope::Payload::HttpRequest(request)),
        };
        tokio::time::timeout(
            Duration::from_secs(5),
            socket.send(Message::Binary(frame.encode_to_vec().into())),
        )
        .await
        .map_err(|_| TransportError::Unavailable)?
        .map_err(|_| TransportError::Unavailable)?;
    }
    Ok(())
}

async fn send_data_cancel(
    socket: &mut WebSocket,
    lease: rdc_server_application::routing::ConnectionLease,
    channel: &v1::Uuid,
    cancel: v1::DataStreamCancel,
) -> Result<(), TransportError> {
    let frame = v1::DataEnvelope {
        version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
        data_channel_uuid: Some(channel.clone()),
        control_fence: Some(super::session::fence(lease)),
        message_uuid: Some(super::session::wire_uuid(uuid::Uuid::new_v4())),
        payload: Some(v1::data_envelope::Payload::Cancel(cancel)),
    };
    tokio::time::timeout(
        Duration::from_secs(5),
        socket.send(Message::Binary(frame.encode_to_vec().into())),
    )
    .await
    .map_err(|_| TransportError::Unavailable)?
    .map_err(|_| TransportError::Unavailable)
}

async fn send_pending_http_cancels(
    socket: &mut WebSocket,
    state: &AppState,
    lease: rdc_server_application::routing::ConnectionLease,
    channel: &v1::Uuid,
) -> Result<(), TransportError> {
    if !state
        .transport
        .routes
        .is_current(lease)
        .await
        .map_err(|_| TransportError::Unavailable)?
    {
        return Err(TransportError::Unauthenticated);
    }
    for _ in 0..4 {
        let Some(cancel) = state.transport.data.next_file_cancel(lease, channel)? else {
            break;
        };
        send_data_cancel(socket, lease, channel, cancel).await?;
    }
    for _ in 0..4 {
        let Some(cancel) = state.transport.data.next_http_cancel(lease, channel)? else {
            break;
        };
        send_data_cancel(socket, lease, channel, cancel).await?;
    }
    Ok(())
}

/// Ignore a late frame only for a previously admitted and cancelled file.
/// Other unknown IDs remain protocol errors; a tombstone grants no authority.
fn cancelled_file_frame(
    state: &AppState,
    lease: rdc_server_application::routing::ConnectionLease,
    channel: &v1::Uuid,
    payload: &v1::data_envelope::Payload,
) -> bool {
    let id = match payload {
        v1::data_envelope::Payload::FileChunk(chunk) => chunk.transfer_uuid.as_ref(),
        v1::data_envelope::Payload::FileAck(ack) => ack.transfer_uuid.as_ref(),
        v1::data_envelope::Payload::Credit(credit) => {
            match credit
                .stream
                .as_ref()
                .and_then(|stream| stream.owner.as_ref())
            {
                Some(v1::data_stream_ref::Owner::TransferUuid(id)) => Some(id),
                _ => None,
            }
        }
        _ => None,
    };
    id.and_then(|id| uuid::Uuid::from_slice(&id.value).ok())
        .is_some_and(|id| state.transport.data.is_cancelled_file(lease, channel, id))
}

async fn receive_data_frame(
    socket: &mut WebSocket,
    peer: VerifiedDevice,
    state: &AppState,
    lease: rdc_server_application::routing::ConnectionLease,
    channel: &v1::Uuid,
    bytes: &[u8],
) -> Result<(), TransportError> {
    let frame = decode_data_envelope(bytes, DecodeLimits::default())
        .map_err(|_| TransportError::InvalidFrame)?;
    if frame.control_fence.as_ref() != Some(&super::session::fence(lease))
        || frame.data_channel_uuid.as_ref() != Some(channel)
        || state.transport.data.attached(lease, channel).is_err()
        || !state
            .transport
            .routes
            .is_current(lease)
            .await
            .map_err(|_| TransportError::Unavailable)?
    {
        return Err(TransportError::Unauthenticated);
    }
    state
        .transport
        .lifecycle
        .revalidate(peer)
        .await
        .map_err(|_| TransportError::Unauthenticated)?;
    if frame
        .payload
        .as_ref()
        .is_some_and(|payload| cancelled_file_frame(state, lease, channel, payload))
    {
        return Ok(());
    }
    match frame.payload {
        Some(v1::data_envelope::Payload::FileChunk(chunk)) => {
            let ack = state.transport.data.accept_file(lease, channel, &chunk)?;
            let response = v1::DataEnvelope {
                version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
                data_channel_uuid: Some(channel.clone()),
                control_fence: Some(super::session::fence(lease)),
                message_uuid: Some(super::session::wire_uuid(uuid::Uuid::new_v4())),
                payload: Some(v1::data_envelope::Payload::FileAck(ack)),
            };
            tokio::time::timeout(
                Duration::from_secs(5),
                socket.send(Message::Binary(response.encode_to_vec().into())),
            )
            .await
            .map_err(|_| TransportError::Unavailable)?
            .map_err(|_| TransportError::Unavailable)
        }
        Some(v1::data_envelope::Payload::FileAck(ack)) => {
            state
                .transport
                .data
                .accept_upload_ack(lease, channel, &ack, Instant::now())?;
            send_next_upload(socket, state, lease, channel).await
        }
        Some(v1::data_envelope::Payload::HttpResponse(event)) => {
            state
                .transport
                .data
                .accept_http_event(lease, channel, event, Instant::now())?;
            send_pending_http(socket, state, lease, channel).await
        }
        Some(v1::data_envelope::Payload::Credit(credit)) => {
            let Some(v1::data_stream_ref::Owner::TransferUuid(id)) =
                credit.stream.and_then(|stream| stream.owner)
            else {
                return Err(TransportError::InvalidFrame);
            };
            let transfer =
                uuid::Uuid::from_slice(&id.value).map_err(|_| TransportError::InvalidFrame)?;
            state.transport.data.accept_upload_credit(
                lease,
                channel,
                transfer,
                credit.bytes_available,
            )?;
            send_next_upload(socket, state, lease, channel).await
        }
        _ => Err(TransportError::InvalidFrame),
    }
}

/// Send receiver-issued HTTP body credits over the already authenticated
/// auxiliary socket. Credits are released only after downstream consumption.
async fn send_pending_http_credits(
    socket: &mut WebSocket,
    state: &AppState,
    lease: rdc_server_application::routing::ConnectionLease,
    channel: &v1::Uuid,
) -> Result<(), TransportError> {
    if !state
        .transport
        .routes
        .is_current(lease)
        .await
        .map_err(|_| TransportError::Unavailable)?
    {
        return Err(TransportError::Unauthenticated);
    }
    while let Some(credit) = state.transport.data.next_http_credit(lease, channel)? {
        let frame = v1::DataEnvelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            data_channel_uuid: Some(channel.clone()),
            control_fence: Some(super::session::fence(lease)),
            message_uuid: Some(super::session::wire_uuid(uuid::Uuid::new_v4())),
            payload: Some(v1::data_envelope::Payload::Credit(credit)),
        };
        tokio::time::timeout(
            state.transport.data.policy().http_stream_timeout,
            socket.send(Message::Binary(frame.encode_to_vec().into())),
        )
        .await
        .map_err(|_| TransportError::Unavailable)?
        .map_err(|_| TransportError::Unavailable)?;
    }
    Ok(())
}

async fn reap_data_streams(
    socket: &mut WebSocket,
    state: &AppState,
    lease: rdc_server_application::routing::ConnectionLease,
    channel: &v1::Uuid,
) -> bool {
    if state.transport.routes.is_current(lease).await.ok() != Some(true) {
        return false;
    }
    let now = Instant::now();
    state
        .transport
        .data
        .expire_uploads(lease, channel, now)
        .is_ok()
        && state
            .transport
            .data
            .expire_http(lease, channel, now)
            .is_ok()
        && send_pending_http_cancels(socket, state, lease, channel)
            .await
            .is_ok()
        && send_pending_http_credits(socket, state, lease, channel)
            .await
            .is_ok()
        && send_next_upload(socket, state, lease, channel)
            .await
            .is_ok()
        && send_pending_http(socket, state, lease, channel)
            .await
            .is_ok()
        && !state.transport.data.file_only_idle(lease, channel, now)
}

async fn revalidate_data_connection(
    peer: VerifiedDevice,
    state: &AppState,
    lease: rdc_server_application::routing::ConnectionLease,
    channel: &v1::Uuid,
) -> bool {
    state.transport.data.attached(lease, channel).is_ok()
        && state.transport.routes.is_current(lease).await.ok() == Some(true)
        && state.transport.lifecycle.revalidate(peer).await.is_ok()
}

async fn drive_data(
    socket: &mut WebSocket,
    peer: VerifiedDevice,
    state: &AppState,
    lease: rdc_server_application::routing::ConnectionLease,
    channel: &v1::Uuid,
) -> ChannelEnd {
    if send_next_upload(socket, state, lease, channel)
        .await
        .is_err()
        || send_pending_http(socket, state, lease, channel)
            .await
            .is_err()
    {
        return ChannelEnd::Unavailable;
    }
    let mut auth_tick = tokio::time::interval(Duration::from_secs(5));
    let mut idle_tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            () = state.shutdown.cancelled() => return ChannelEnd::Shutdown,
            _ = idle_tick.tick() => {
                if !reap_data_streams(socket, state, lease, channel).await {
                    return ChannelEnd::IdleOrUnavailable;
                }
            },
            _ = auth_tick.tick() => {
                if !revalidate_data_connection(peer, state, lease, channel).await {
                    return ChannelEnd::RevalidationFailed;
                }
            }
            message = socket.recv() => match message {
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {},
                Some(Ok(Message::Binary(bytes))) => {
                    if let Err(error) = receive_data_frame(socket, peer, state, lease, channel, &bytes).await {
                        return channel_end(error);
                    }
                }
                Some(Ok(Message::Close(_))) | None => return ChannelEnd::PeerClosed,
                Some(Ok(_)) => return ChannelEnd::InvalidFrame,
                Some(Err(_)) => return ChannelEnd::SocketError,
            },
        }
    }
}

async fn handle_data(mut socket: WebSocket, state: AppState) {
    let Ok(peer) = state
        .operations
        .observe(
            "wss",
            "data_auth",
            authenticate(
                &mut socket,
                &state.transport,
                &state.auth_budget,
                AuthPurpose::Data,
            ),
            transport_outcome,
        )
        .await
    else {
        return;
    };
    let Some((lease, channel)) = state
        .operations
        .observe(
            "wss",
            "data_attach",
            async {
                if !state
                    .transport
                    .data
                    .has_pending(peer.device_uuid, Instant::now())
                {
                    return None;
                }
                data_session(&mut socket, peer, &state).await
            },
            |result| admission_outcome(result.as_ref()),
        )
        .await
    else {
        return;
    };
    let observation = state.channels.attached(ChannelKind::Data);
    let end = drive_data(&mut socket, peer, &state, lease, &channel).await;
    state.transport.data.detach(lease, &channel);
    let _ = tokio::time::timeout(
        Duration::from_millis(500),
        socket.send(Message::Close(None)),
    )
    .await;
    observation.close(end);
}

/// Serve two binary WebSocket channels behind Coolify TLS termination.
///
/// # Errors
/// An untrusted request is denied until its device key proves possession.
pub async fn serve_wss(
    listener: TcpListener,
    state: Arc<TransportState>,
    shutdown: CancellationToken,
) -> Result<(), TransportError> {
    let app = Router::new()
        .route("/device/v1/connect", get(upgrade))
        .route("/device/v1/data", get(upgrade_data))
        .route("/device/v1/pair", get(upgrade_pairing))
        .route("/device/v1/unregister", get(upgrade_unregister))
        .with_state(AppState {
            transport: state,
            shutdown: shutdown.clone(),
            auth_budget: Arc::new(Semaphore::new(64)),
            pairing_budget: Arc::new(Semaphore::new(32)),
            operations: OperationMetrics::from_global(),
            channels: ChannelMetrics::from_global(),
        });
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown.cancelled_owned())
        .await
        .map_err(|_| TransportError::Unavailable)
}

#[cfg(test)]
mod data_wss_tests {
    use super::*;
    use crate::{live_routes::LiveRoutes, memory::MemoryStore};
    use futures_util::{SinkExt, StreamExt};
    use rcgen::{KeyPair, PublicKeyData};
    use rdc_server_application::{
        ConnectionProjection, OperatingSystem, RegisteredDevice, routing::ConnectionLifecycle,
        terminals::CurrentTerminalRoute,
    };
    use rdc_server_domain::{
        AccessGrant, DeviceRegistration, DeviceUuid, KeyFingerprint, PrincipalRef,
        route::ServerEpochUuid,
    };
    use ring::{
        rand::SystemRandom,
        signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair},
    };
    use sha2::{Digest, Sha256};
    use tokio_tungstenite::tungstenite::Message as ClientMessage;

    struct NoopHandler;
    impl super::super::FrameHandler for NoopHandler {
        fn attached(
            &self,
            _: rdc_server_application::routing::ConnectionLease,
            _: mpsc::Sender<v1::Envelope>,
        ) -> super::super::HandlerFuture<'_> {
            Box::pin(async { Ok(()) })
        }
        fn received(
            &self,
            _: rdc_server_application::routing::ConnectionLease,
            _: v1::Envelope,
        ) -> super::super::HandlerFuture<'_> {
            Box::pin(async { Ok(()) })
        }
        fn detached(
            &self,
            _: rdc_server_application::routing::ConnectionLease,
        ) -> super::super::HandlerFuture<'_> {
            Box::pin(async { Ok(()) })
        }
    }

    async fn dial(
        port: u16,
        path: &str,
        key: &KeyPair,
        device_uuid: uuid::Uuid,
    ) -> Result<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        Box<dyn std::error::Error>,
    > {
        use rdc_protocol_wire::auth::{AuthPurpose, proof_message};
        let endpoint = format!("ws://127.0.0.1:{port}{path}");
        let (mut socket, _) = tokio_tungstenite::connect_async(endpoint).await?;
        let challenge = tokio::time::timeout(Duration::from_secs(3), socket.next())
            .await?
            .ok_or("missing proof challenge")??;
        let ClientMessage::Binary(bytes) = challenge else {
            return Err("expected binary proof challenge".into());
        };
        let challenge = v1::DeviceAuthChallenge::decode(bytes)?;
        let purpose = if path.ends_with("/data") {
            AuthPurpose::Data
        } else {
            AuthPurpose::Control
        };
        let message = proof_message(&challenge.nonce, device_uuid.as_bytes(), purpose)
            .map_err(|_| "invalid challenge")?;
        let random = SystemRandom::new();
        let pair = EcdsaKeyPair::from_pkcs8(
            &ECDSA_P256_SHA256_FIXED_SIGNING,
            &key.serialize_der(),
            &random,
        )
        .map_err(|_| "invalid signing key")?;
        let signature = pair
            .sign(&random, &message)
            .map_err(|_| "signature failure")?;
        let proof = v1::DeviceAuthProof {
            device_uuid: Some(super::super::session::wire_uuid(device_uuid)),
            public_key_spki: key.subject_public_key_info(),
            signature: signature.as_ref().to_vec(),
        };
        socket
            .send(ClientMessage::Binary(proof.encode_to_vec().into()))
            .await?;
        Ok(socket)
    }

    // One integrated acceptance fixture spans signed proof of possession,
    // both real WebSockets, negative authentication and binary data exchange.
    #[expect(
        clippy::too_many_lines,
        reason = "This test verifies a complete proof-authenticated control/data lifecycle"
    )]
    #[tokio::test]
    async fn device_key_data_upgrade_requires_live_control_nonce_and_rejects_replay()
    -> Result<(), Box<dyn std::error::Error>> {
        let device_id = uuid::Uuid::new_v4();
        let other_id = uuid::Uuid::new_v4();
        let device_key = KeyPair::generate()?;
        let unregistered_key = KeyPair::generate()?;
        let fingerprint =
            KeyFingerprint::new(Sha256::digest(device_key.subject_public_key_info()).into());
        let registry = Arc::new(MemoryStore::default());
        let device_uuid = DeviceUuid::new(device_id)?;
        let mut registration =
            DeviceRegistration::pending(device_uuid, "owned device".into(), fingerprint)?;
        registration.approve(fingerprint)?;
        registry
            .insert(
                RegisteredDevice {
                    registration,
                    os: OperatingSystem::Linux,
                    architecture: "x86_64".into(),
                },
                AccessGrant::new(
                    PrincipalRef::new("test".into(), "caller".into())?,
                    device_uuid,
                ),
                ConnectionProjection::default(),
            )
            .map_err(|e| format!("{e:?}"))?;
        let routes = Arc::new(LiveRoutes::new(
            ServerEpochUuid::new(uuid::Uuid::new_v4())?,
            registry.clone(),
        ));
        let lifecycle = Arc::new(ConnectionLifecycle::new(
            registry,
            routes.clone(),
            Arc::new(crate::live_routes::SystemClock::default()),
        ));
        let mut policy = super::super::TransportPolicy::default();
        policy.capabilities.terminal = true;
        policy.capabilities.files = true;
        let data_policy = rdc_server_application::data_channel::DataChannelPolicy {
            attach_timeout: Duration::from_secs(2),
            ..Default::default()
        };
        let data_admissions = Arc::new(
            super::super::data::DataChannelAdmissions::with_policy(data_policy)
                .map_err(|_| "test policy invalid")?,
        );
        let state = super::super::TransportState::with_data(
            lifecycle,
            routes.clone(),
            Arc::new(NoopHandler),
            policy,
            data_admissions,
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let shutdown = CancellationToken::new();
        let server = tokio::spawn(serve_wss(listener, state.clone(), shutdown.clone()));

        // A registered SPKI cannot authenticate without the private key.
        // Replaying a proof frame against a fresh challenge must also fail.
        let endpoint = format!("ws://127.0.0.1:{port}/device/v1/connect");
        let (mut forged, _) = tokio_tungstenite::connect_async(&endpoint).await?;
        let first = tokio::time::timeout(Duration::from_secs(3), forged.next())
            .await?
            .ok_or("missing initial challenge")??;
        let ClientMessage::Binary(bytes) = first else {
            return Err("missing binary challenge".into());
        };
        let first_nonce = v1::DeviceAuthChallenge::decode(bytes)?.nonce;
        let proof = v1::DeviceAuthProof {
            device_uuid: Some(super::super::session::wire_uuid(device_id)),
            public_key_spki: device_key.subject_public_key_info(),
            signature: vec![0u8; 64],
        };
        forged
            .send(ClientMessage::Binary(proof.encode_to_vec().into()))
            .await?;
        let result = tokio::time::timeout(Duration::from_secs(3), forged.next()).await?;
        assert!(!matches!(result, Some(Ok(ClientMessage::Binary(_)))));
        let (mut old_auth_socket, _) = tokio_tungstenite::connect_async(&endpoint).await?;
        let next = tokio::time::timeout(Duration::from_secs(3), old_auth_socket.next())
            .await?
            .ok_or("missing second challenge")??;
        let ClientMessage::Binary(bytes) = next else {
            return Err("missing binary second challenge".into());
        };
        let second_nonce = v1::DeviceAuthChallenge::decode(bytes)?.nonce;
        assert_ne!(first_nonce, second_nonce);
        let random = SystemRandom::new();
        let pair = EcdsaKeyPair::from_pkcs8(
            &ECDSA_P256_SHA256_FIXED_SIGNING,
            &device_key.serialize_der(),
            &random,
        )
        .map_err(|_| "invalid replay test key")?;
        let signed = rdc_protocol_wire::auth::proof_message(
            &first_nonce,
            device_id.as_bytes(),
            AuthPurpose::Control,
        )
        .map_err(|_| "invalid replay test challenge")?;
        let mut old_proof = proof;
        old_proof.signature = pair
            .sign(&random, &signed)
            .map_err(|_| "replay test signing failed")?
            .as_ref()
            .to_vec();
        old_auth_socket
            .send(ClientMessage::Binary(old_proof.encode_to_vec().into()))
            .await?;
        let result = tokio::time::timeout(Duration::from_secs(3), old_auth_socket.next()).await?;
        assert!(!matches!(result, Some(Ok(ClientMessage::Binary(_)))));

        // A valid device signature for the data purpose is not a control credential.
        let (mut cross_purpose, _) = tokio_tungstenite::connect_async(&endpoint).await?;
        let challenge = tokio::time::timeout(Duration::from_secs(3), cross_purpose.next())
            .await?
            .ok_or("missing cross-purpose challenge")??;
        let ClientMessage::Binary(bytes) = challenge else {
            return Err("expected cross-purpose binary challenge".into());
        };
        let nonce = v1::DeviceAuthChallenge::decode(bytes)?.nonce;
        let data_only =
            rdc_protocol_wire::auth::proof_message(&nonce, device_id.as_bytes(), AuthPurpose::Data)
                .map_err(|_| "invalid cross-purpose message")?;
        let invalid_purpose = v1::DeviceAuthProof {
            device_uuid: Some(super::super::session::wire_uuid(device_id)),
            public_key_spki: device_key.subject_public_key_info(),
            signature: pair
                .sign(&random, &data_only)
                .map_err(|_| "cross-purpose signing failed")?
                .as_ref()
                .to_vec(),
        };
        cross_purpose
            .send(ClientMessage::Binary(
                invalid_purpose.encode_to_vec().into(),
            ))
            .await?;
        let denied = tokio::time::timeout(Duration::from_secs(3), cross_purpose.next()).await?;
        assert!(!matches!(denied, Some(Ok(ClientMessage::Binary(_)))));

        let mut control = dial(port, "/device/v1/connect", &device_key, device_id).await?;
        let hello = v1::Envelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            message_uuid: Some(super::super::session::wire_uuid(uuid::Uuid::new_v4())),
            payload: Some(v1::envelope::Payload::ClientHello(Box::new(
                v1::ClientHello {
                    device_uuid: Some(super::super::session::wire_uuid(device_id)),
                    boot_uuid: Some(super::super::session::wire_uuid(uuid::Uuid::new_v4())),
                    client_version: "0.1.0".into(),
                    release_channel: "stable".into(),
                    capabilities: Some(v1::Capabilities {
                        terminal: true,
                        files: true,
                        http_proxy: false,
                        ..Default::default()
                    }),
                    limits: Some(super::super::TransportPolicy::default().limits),
                },
            ))),
            ..Default::default()
        };
        control
            .send(ClientMessage::Binary(hello.encode_to_vec().into()))
            .await?;
        let welcome = tokio::time::timeout(Duration::from_secs(3), control.next())
            .await?
            .ok_or("control channel closed")??;
        let ClientMessage::Binary(bytes) = welcome else {
            return Err("expected authenticated control welcome".into());
        };
        let frame = decode_envelope(&bytes, DecodeLimits::default())
            .map_err(|_| "invalid control welcome")?;
        assert!(matches!(
            frame.payload,
            Some(v1::envelope::Payload::ServerWelcome(_))
        ));
        let control_fence = frame.fence.ok_or("missing route")?;
        let lease = routes
            .current(device_uuid)
            .await
            .map_err(|e| format!("{e:?}"))?
            .ok_or("no current control lease")?;
        // A configured short attach budget closes an idle data upgrade even
        // if the authenticated peer sends no initial Protobuf Hello.
        let silent_transfer = uuid::Uuid::new_v4();
        let (_probe, _receiver) =
            state
                .data
                .request_file(lease, silent_transfer, Instant::now())?;
        let mut silent_data = dial(port, "/device/v1/data", &device_key, device_id).await?;
        let idle_end = tokio::time::timeout(Duration::from_secs(4), silent_data.next()).await?;
        assert!(!matches!(idle_end, Some(Ok(ClientMessage::Binary(_)))));
        state.data.cancel_file(lease, silent_transfer);

        let transfer = uuid::Uuid::new_v4();
        let (demand, mut downloaded) = state.data.request_file(lease, transfer, Instant::now())?;
        assert_eq!(
            demand.transfer_uuids,
            vec![super::super::session::wire_uuid(transfer)]
        );
        let make_hello = |nonce: Vec<u8>| v1::DataEnvelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            data_channel_uuid: demand.data_channel_uuid.clone(),
            control_fence: Some(control_fence.clone()),
            message_uuid: Some(super::super::session::wire_uuid(uuid::Uuid::new_v4())),
            payload: Some(v1::data_envelope::Payload::Hello(v1::DataChannelHello {
                nonce,
            })),
        };

        // A different device cannot even upgrade the auxiliary WebSocket.
        let mut other = dial(port, "/device/v1/data", &unregistered_key, other_id).await?;
        assert!(!matches!(
            tokio::time::timeout(Duration::from_secs(3), other.next()).await?,
            Some(Ok(ClientMessage::Binary(_)))
        ));

        let mut denied = dial(port, "/device/v1/data", &device_key, device_id).await?;
        let mut invalid_nonce = demand.nonce.clone();
        invalid_nonce[0] ^= 1;
        denied
            .send(ClientMessage::Binary(
                make_hello(invalid_nonce).encode_to_vec().into(),
            ))
            .await?;
        let wrong_response = tokio::time::timeout(Duration::from_secs(3), denied.next()).await?;
        assert!(!matches!(
            wrong_response,
            Some(Ok(ClientMessage::Binary(_)))
        ));

        let mut data = dial(port, "/device/v1/data", &device_key, device_id).await?;
        data.send(ClientMessage::Binary(
            make_hello(demand.nonce.clone()).encode_to_vec().into(),
        ))
        .await?;
        let reply = tokio::time::timeout(Duration::from_secs(3), data.next())
            .await?
            .ok_or("data socket closed without Welcome")??;
        let ClientMessage::Binary(reply) = reply else {
            return Err("expected data Welcome binary frame".into());
        };
        let approved = decode_data_envelope(&reply, DecodeLimits::default())
            .map_err(|_| "invalid data Welcome")?;
        assert_eq!(approved.control_fence, Some(control_fence.clone()));
        assert!(matches!(
            approved.payload,
            Some(v1::data_envelope::Payload::Welcome(_))
        ));

        // Binary bytes from an isolated local file traverse the real mTLS WSS.
        // The named transfer is admitted; the receive queue stays bounded.
        let root = tempfile::tempdir()?;
        let original = [0_u8, 255, 128, 10, 0, 17];
        std::fs::write(root.path().join("source.bin"), original)?;
        let file_bytes = std::fs::read(root.path().join("source.bin"))?;
        let frame = v1::DataEnvelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            data_channel_uuid: demand.data_channel_uuid.clone(),
            control_fence: Some(control_fence.clone()),
            message_uuid: Some(super::super::session::wire_uuid(uuid::Uuid::new_v4())),
            payload: Some(v1::data_envelope::Payload::FileChunk(v1::TransferChunk {
                transfer_uuid: Some(super::super::session::wire_uuid(transfer)),
                offset: 0,
                data: file_bytes.clone(),
                eof: true,
            })),
        };
        data.send(ClientMessage::Binary(frame.encode_to_vec().into()))
            .await?;
        let ack = tokio::time::timeout(Duration::from_secs(3), data.next())
            .await?
            .ok_or("file chunk did not receive an ACK")??;
        let ClientMessage::Binary(ack) = ack else {
            return Err("expected binary transfer acknowledgement".into());
        };
        let ack = decode_data_envelope(&ack, DecodeLimits::default())
            .map_err(|_| "invalid transfer acknowledgement")?;
        let Some(v1::data_envelope::Payload::FileAck(ack)) = ack.payload else {
            return Err("expected transfer acknowledgement".into());
        };
        assert_eq!(
            ack.transfer_uuid,
            Some(super::super::session::wire_uuid(transfer))
        );
        assert_eq!(ack.acknowledged_offset, original.len() as u64);
        let transferred = tokio::time::timeout(Duration::from_secs(3), downloaded.recv())
            .await?
            .ok_or("file queue unexpectedly closed")?;
        assert_eq!(transferred.data, original);
        assert!(transferred.eof);

        // A later authorized upload reuses this already attached mTLS data
        // socket. The timer wakes its sender without requiring another dial.
        let upload_id = uuid::Uuid::new_v4();
        let payload = vec![7_u8, 8, 9];
        let (updated, upload_done) =
            state
                .data
                .request_upload(lease, upload_id, payload.clone(), Instant::now())?;
        assert_eq!(updated.data_channel_uuid, demand.data_channel_uuid);
        // A late owner cannot be sent before its explicit per-transfer data
        // credit proves the client consumed the control-plane admission.
        assert!(
            tokio::time::timeout(Duration::from_millis(300), data.next())
                .await
                .is_err()
        );
        let credit = v1::DataEnvelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            data_channel_uuid: demand.data_channel_uuid.clone(),
            control_fence: Some(control_fence.clone()),
            message_uuid: Some(super::super::session::wire_uuid(uuid::Uuid::new_v4())),
            payload: Some(v1::data_envelope::Payload::Credit(v1::DataStreamCredit {
                stream: Some(v1::DataStreamRef {
                    owner: Some(v1::data_stream_ref::Owner::TransferUuid(
                        super::super::session::wire_uuid(upload_id),
                    )),
                }),
                bytes_available: 65_536,
            })),
        };
        data.send(ClientMessage::Binary(credit.encode_to_vec().into()))
            .await?;
        let upload_frame = tokio::time::timeout(Duration::from_secs(3), data.next())
            .await?
            .ok_or("late upload not dispatched on attached socket")??;
        let ClientMessage::Binary(upload_frame) = upload_frame else {
            return Err("expected late binary upload frame".into());
        };
        let upload_frame = decode_data_envelope(&upload_frame, DecodeLimits::default())
            .map_err(|_| "late upload frame failed validation")?;
        let Some(v1::data_envelope::Payload::FileChunk(upload_chunk)) = upload_frame.payload else {
            return Err("late upload was not a file chunk".into());
        };
        assert_eq!(
            upload_chunk.transfer_uuid,
            Some(super::super::session::wire_uuid(upload_id))
        );
        assert_eq!(upload_chunk.data, payload);
        assert!(upload_chunk.eof);
        let upload_ack = v1::DataEnvelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            data_channel_uuid: demand.data_channel_uuid.clone(),
            control_fence: Some(control_fence.clone()),
            message_uuid: Some(super::super::session::wire_uuid(uuid::Uuid::new_v4())),
            payload: Some(v1::data_envelope::Payload::FileAck(v1::TransferAck {
                transfer_uuid: Some(super::super::session::wire_uuid(upload_id)),
                acknowledged_offset: upload_chunk.data.len() as u64,
            })),
        };
        data.send(ClientMessage::Binary(upload_ack.encode_to_vec().into()))
            .await?;
        tokio::time::timeout(Duration::from_secs(3), upload_done).await???;

        // Cancelling a late transfer may race with its already-sent credit.
        // The old credit must not disconnect the shared mTLS data socket.
        let withdrawn = uuid::Uuid::new_v4();
        let (_cancelled_demand, _cancelled_result) =
            state
                .data
                .request_upload(lease, withdrawn, vec![12], Instant::now())?;
        state.data.cancel_file(lease, withdrawn);
        let survivor = uuid::Uuid::new_v4();
        let (_survivor_demand, survivor_done) =
            state
                .data
                .request_upload(lease, survivor, vec![21, 22], Instant::now())?;
        let credit_for = |id: uuid::Uuid| {
            let mut grant = credit.clone();
            grant.message_uuid = Some(super::super::session::wire_uuid(uuid::Uuid::new_v4()));
            if let Some(v1::data_envelope::Payload::Credit(value)) = grant.payload.as_mut() {
                value.stream = Some(v1::DataStreamRef {
                    owner: Some(v1::data_stream_ref::Owner::TransferUuid(
                        super::super::session::wire_uuid(id),
                    )),
                });
            }
            grant
        };
        data.send(ClientMessage::Binary(
            credit_for(withdrawn).encode_to_vec().into(),
        ))
        .await?;
        data.send(ClientMessage::Binary(
            credit_for(survivor).encode_to_vec().into(),
        ))
        .await?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
        let mut got_file_cancel = false;
        let survivor_chunk = loop {
            let next = tokio::time::timeout_at(deadline, data.next())
                .await?
                .ok_or("shared socket closed after cancelled credit")??;
            let ClientMessage::Binary(bytes) = next else {
                return Err("expected an authenticated binary frame".into());
            };
            let reply = decode_data_envelope(&bytes, DecodeLimits::default())
                .map_err(|_| "invalid auxiliary response")?;
            match reply.payload {
                Some(v1::data_envelope::Payload::FileChunk(chunk)) => break chunk,
                Some(v1::data_envelope::Payload::Cancel(_)) => {
                    got_file_cancel = true;
                }
                _ => return Err("unrelated frame on file data socket".into()),
            }
        };
        assert_eq!(
            survivor_chunk.transfer_uuid,
            Some(super::super::session::wire_uuid(survivor))
        );
        assert_eq!(survivor_chunk.data, vec![21, 22]);
        let survivor_ack = v1::DataEnvelope {
            payload: Some(v1::data_envelope::Payload::FileAck(v1::TransferAck {
                transfer_uuid: Some(super::super::session::wire_uuid(survivor)),
                acknowledged_offset: 2,
            })),
            message_uuid: Some(super::super::session::wire_uuid(uuid::Uuid::new_v4())),
            ..credit.clone()
        };
        data.send(ClientMessage::Binary(survivor_ack.encode_to_vec().into()))
            .await?;
        tokio::time::timeout(Duration::from_secs(3), survivor_done).await???;

        // A file-only auxiliary socket must sleep promptly after its final
        // ACK; its independent control route remains fully authenticated.
        let close_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let next = tokio::time::timeout_at(close_deadline, data.next()).await?;
            let Some(Ok(ClientMessage::Binary(bytes))) = next else {
                break;
            };
            let frame = decode_data_envelope(&bytes, DecodeLimits::default())
                .map_err(|_| "unexpected malformed data before close")?;
            if !matches!(frame.payload, Some(v1::data_envelope::Payload::Cancel(_))) {
                return Err("unexpected data frame after completion".into());
            }
            got_file_cancel = true;
        }
        assert!(got_file_cancel, "cancel was never delivered to client");
        assert!(
            routes
                .is_current(lease)
                .await
                .map_err(|e| format!("{e:?}"))?
        );

        // Consuming the nonce removes upgrade eligibility for this device.
        let mut late = dial(port, "/device/v1/data", &device_key, device_id).await?;
        assert!(!matches!(
            tokio::time::timeout(Duration::from_secs(3), late.next()).await?,
            Some(Ok(ClientMessage::Binary(_)))
        ));

        control.close(None).await?;
        tokio::time::timeout(Duration::from_secs(3), async {
            while routes
                .is_current(lease)
                .await
                .map_err(|e| format!("{e:?}"))?
            {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Ok::<(), String>(())
        })
        .await??;
        let after_control_loss = tokio::time::timeout(Duration::from_secs(8), data.next()).await?;
        assert!(!matches!(
            after_control_loss,
            Some(Ok(ClientMessage::Binary(_)))
        ));
        shutdown.cancel();
        server.await??;
        Ok(())
    }
}

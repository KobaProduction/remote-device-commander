//! Dedicated first-run socket. No routed device commands are accepted here.
use super::{
    TransportError,
    auth::{AuthBudget, prove},
};
use crate::pairing::{Admission, LIFETIME, PairingHub};
use axum::extract::ws::{Message, WebSocket};
use prost::Message as _;
use rdc_protocol_wire::{
    auth::AuthPurpose,
    v1::{DevicePairingReply, DevicePairingRequest, DevicePairingStatus, Uuid},
};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

const IO_TIMEOUT: Duration = Duration::from_secs(5);

async fn reply(socket: &mut WebSocket, reply: DevicePairingReply) -> Result<(), TransportError> {
    tokio::time::timeout(
        IO_TIMEOUT,
        socket.send(Message::Binary(reply.encode_to_vec().into())),
    )
    .await
    .map_err(|_| TransportError::Unavailable)?
    .map_err(|_| TransportError::Unavailable)
}

fn final_status(status: DevicePairingStatus, temporary: bool) -> DevicePairingReply {
    DevicePairingReply {
        status: status.into(),
        pairing_uuid: None,
        verification_code: String::new(),
        expires_seconds: 0,
        temporary,
    }
}

pub(super) async fn handle(
    mut socket: WebSocket,
    hub: Arc<PairingHub>,
    budget: AuthBudget,
    shutdown: CancellationToken,
) -> Result<(), TransportError> {
    let result = exchange(&mut socket, hub, budget, shutdown).await;
    let _ = tokio::time::timeout(IO_TIMEOUT, socket.send(Message::Close(None))).await;
    result
}

async fn exchange(
    socket: &mut WebSocket,
    hub: Arc<PairingHub>,
    budget: AuthBudget,
    shutdown: CancellationToken,
) -> Result<(), TransportError> {
    let peer = prove(socket, &budget, AuthPurpose::Pairing).await?;
    let Some(Ok(Message::Binary(bytes))) = tokio::time::timeout(IO_TIMEOUT, socket.recv())
        .await
        .map_err(|_| TransportError::InvalidFrame)?
    else {
        return Err(TransportError::InvalidFrame);
    };
    if bytes.len() > 20_480 {
        return Err(TransportError::InvalidFrame);
    }
    let request = DevicePairingRequest::decode(bytes).map_err(|_| TransportError::InvalidFrame)?;
    match hub.admit(peer, request).await {
        Admission::Complete(status) => reply(socket, final_status(status, false)).await,
        Admission::Pending(ticket) => wait_for_confirmation(socket, ticket, shutdown).await,
    }
}

async fn wait_for_confirmation(
    socket: &mut WebSocket,
    mut ticket: crate::pairing::Ticket,
    shutdown: CancellationToken,
) -> Result<(), TransportError> {
    reply(
        socket,
        DevicePairingReply {
            status: DevicePairingStatus::Pending.into(),
            pairing_uuid: Some(Uuid {
                value: ticket.uuid.as_bytes().to_vec(),
            }),
            verification_code: ticket.code.clone(),
            expires_seconds: u32::try_from(LIFETIME.as_secs())
                .map_err(|_| TransportError::Unavailable)?,
            temporary: ticket.temporary,
        },
    )
    .await?;
    let deadline = tokio::time::sleep(LIFETIME);
    tokio::pin!(deadline);
    let mut heartbeat = tokio::time::interval(Duration::from_secs(15));
    heartbeat.tick().await;
    let status = loop {
        tokio::select! {
            () = shutdown.cancelled() => return Ok(()),
            () = &mut deadline => break DevicePairingStatus::Expired,
            _ = heartbeat.tick() => {
                tokio::time::timeout(IO_TIMEOUT, socket.send(Message::Ping(Vec::new().into()))).await
                    .map_err(|_| TransportError::Unavailable)?
                    .map_err(|_| TransportError::Unavailable)?;
            },
            result = &mut ticket.result => break result.unwrap_or(DevicePairingStatus::Expired),
            incoming = socket.recv() => {
                if !matches!(incoming, Some(Ok(Message::Ping(_) | Message::Pong(_)))) {
                    return Ok(());
                }
            }
        }
    };
    reply(socket, final_status(status, ticket.temporary)).await
}

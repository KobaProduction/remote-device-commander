//! One common authenticated envelope lifecycle for gRPC and WSS.
use super::{TransportError, TransportState, policy};
use prost::Message as _;
use rdc_protocol_wire::{DecodeLimits, v1, validate_envelope};
use rdc_server_application::{
    Capabilities,
    routing::{ConnectionLease, ConnectionOffer, VerifiedDevice},
};
use rdc_server_domain::route::DeviceBootUuid;
use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::mpsc;

pub(super) struct Session {
    pub lease: ConnectionLease,
    device: VerifiedDevice,
    state: Arc<TransportState>,
    outgoing: mpsc::Sender<v1::Envelope>,
    limits: DecodeLimits,
    max_envelope: usize,
    last_sequence: u64,
    processed_results: u64,
    last_heartbeat: tokio::time::Instant,
    credential_deadline: tokio::time::Instant,
}
pub(super) fn wire_uuid(value: uuid::Uuid) -> v1::Uuid {
    v1::Uuid {
        value: value.as_bytes().to_vec(),
    }
}
pub(super) fn fence(lease: ConnectionLease) -> v1::RouteFence {
    v1::RouteFence {
        device_uuid: Some(wire_uuid(lease.device_uuid.value())),
        boot_uuid: Some(wire_uuid(lease.boot_uuid.value())),
        connection_uuid: Some(wire_uuid(lease.connection_uuid.value())),
        server_epoch_uuid: Some(wire_uuid(lease.server_epoch_uuid.value())),
        generation: lease.generation,
    }
}
pub(super) fn envelope(lease: ConnectionLease, payload: v1::envelope::Payload) -> v1::Envelope {
    v1::Envelope {
        version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
        message_uuid: Some(wire_uuid(uuid::Uuid::new_v4())),
        fence: Some(fence(lease)),
        payload: Some(payload),
        ..Default::default()
    }
}
async fn record_client_metadata(
    state: &TransportState,
    device: VerifiedDevice,
    hello: &v1::ClientHello,
) -> Result<(), TransportError> {
    if let Some(registry) = &state.terminal_limits {
        registry
            .record_client_version(
                device.device_uuid,
                &hello.client_version,
                &hello.release_channel,
            )
            .await
            .map_err(|_| TransportError::Unavailable)?;
    }
    Ok(())
}

impl Session {
    pub(super) async fn attach(
        device: VerifiedDevice,
        hello: v1::Envelope,
        state: Arc<TransportState>,
        outgoing: mpsc::Sender<v1::Envelope>,
    ) -> Result<Self, TransportError> {
        let mut negotiated_policy = state.policy.clone();
        if let Some(settings) = &state.terminal_limits {
            let limit = settings
                .terminal_limit(device.device_uuid)
                .await
                .map_err(|_| TransportError::Unavailable)?
                .ok_or(TransportError::Unauthenticated)?;
            if !(1..=10).contains(&limit) {
                return Err(TransportError::InvalidFrame);
            }
            negotiated_policy.limits.max_terminals = u32::from(limit);
        }
        let negotiation = policy::establish(&hello, device, &negotiated_policy)?;
        let Some(v1::envelope::Payload::ClientHello(hello)) = &hello.payload else {
            return Err(TransportError::InvalidFrame);
        };
        let boot = hello
            .boot_uuid
            .as_ref()
            .ok_or(TransportError::InvalidFrame)?;
        let boot_uuid = DeviceBootUuid::new(
            uuid::Uuid::from_slice(&boot.value).map_err(|_| TransportError::InvalidFrame)?,
        )
        .map_err(|_| TransportError::InvalidFrame)?;
        let limits = DecodeLimits::new(
            negotiation.limits.max_envelope_bytes as usize,
            negotiation.limits.max_chunk_bytes as usize,
        )
        .map_err(|_| TransportError::InvalidFrame)?;
        let max_envelope = negotiation.limits.max_envelope_bytes as usize;
        let capabilities = &negotiation.capabilities;
        record_client_metadata(&state, device, hello).await?;
        let lease = state
            .lifecycle
            .connect(
                device,
                ConnectionOffer {
                    boot_uuid,
                    capabilities: Capabilities {
                        terminal: capabilities.terminal,
                        files: capabilities.files,
                        http_proxy: capabilities.http_proxy,
                    },
                },
            )
            .await
            .map_err(|_| TransportError::Unauthenticated)?;
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|value| u64::try_from(value.as_millis()).ok())
            .ok_or(TransportError::Unauthenticated)?;
        let credential_deadline = tokio::time::Instant::now()
            .checked_add(Duration::from_millis(
                device.expires_unix_ms.saturating_sub(now_ms),
            ))
            .ok_or(TransportError::Unauthenticated)?;
        let welcome = envelope(
            lease,
            v1::envelope::Payload::ServerWelcome(v1::ServerWelcome {
                capabilities: Some(negotiation.capabilities),
                limits: Some(negotiation.limits),
            }),
        );
        if welcome.encoded_len() > max_envelope || outgoing.try_send(welcome).is_err() {
            let _ = state.lifecycle.disconnect(lease).await;
            return Err(TransportError::Unavailable);
        }
        if state
            .handler
            .attached(lease, outgoing.clone())
            .await
            .is_err()
        {
            let _ = state.lifecycle.disconnect(lease).await;
            let _ = state.handler.detached(lease).await;
            return Err(TransportError::Unavailable);
        }
        Ok(Self {
            lease,
            device,
            state,
            outgoing,
            limits,
            max_envelope,
            last_sequence: 0,
            processed_results: 0,
            last_heartbeat: tokio::time::Instant::now(),
            credential_deadline,
        })
    }

    pub(super) fn decode_limits(&self) -> DecodeLimits {
        self.limits
    }

    pub(super) async fn received(&mut self, frame: v1::Envelope) -> Result<(), TransportError> {
        self.checked(&frame).await?;
        if let Some(v1::envelope::Payload::Heartbeat(mut heartbeat)) = frame.payload {
            if heartbeat.sequence <= self.last_sequence || heartbeat.processed_results.is_some() {
                return Err(TransportError::InvalidFrame);
            }
            self.state
                .lifecycle
                .heartbeat(self.device, self.lease)
                .await
                .map_err(|_| TransportError::Unauthenticated)?;
            self.last_sequence = heartbeat.sequence;
            self.last_heartbeat = tokio::time::Instant::now();
            heartbeat.processed_results = Some(self.processed_results);
            self.outgoing
                .try_send(envelope(
                    self.lease,
                    v1::envelope::Payload::Heartbeat(heartbeat),
                ))
                .map_err(|_| TransportError::Unavailable)?;
            return Ok(());
        }
        if matches!(
            frame.payload,
            Some(
                v1::envelope::Payload::ClientHello(_)
                    | v1::envelope::Payload::ServerWelcome(_)
                    | v1::envelope::Payload::Command(_)
                    | v1::envelope::Payload::DataChannelDemand(_)
                    | v1::envelope::Payload::DataChannelClose(_)
            )
        ) {
            return Err(TransportError::InvalidFrame);
        }
        let result = matches!(frame.payload, Some(v1::envelope::Payload::CommandResult(_)));
        self.state.handler.received(self.lease, frame).await?;
        if result {
            self.processed_results = self.processed_results.saturating_add(1);
        }
        Ok(())
    }

    pub(super) async fn checked(&self, frame: &v1::Envelope) -> Result<(), TransportError> {
        validate_envelope(frame, self.limits).map_err(|_| TransportError::InvalidFrame)?;
        if frame.encoded_len() > self.max_envelope
            || frame.fence.as_ref() != Some(&fence(self.lease))
            || !self
                .state
                .routes
                .is_current(self.lease)
                .await
                .map_err(|_| TransportError::Unavailable)?
        {
            return Err(TransportError::InvalidFrame);
        }
        Ok(())
    }

    pub(super) async fn tick(&self) -> Result<(), TransportError> {
        if self.last_heartbeat.elapsed() > Duration::from_secs(45)
            || tokio::time::Instant::now() >= self.credential_deadline
        {
            return Err(TransportError::Unauthenticated);
        }
        self.state
            .lifecycle
            .revalidate(self.device)
            .await
            .map_err(|_| TransportError::Unauthenticated)?;
        if !self
            .state
            .routes
            .is_current(self.lease)
            .await
            .map_err(|_| TransportError::Unavailable)?
        {
            return Err(TransportError::Unauthenticated);
        }
        Ok(())
    }

    pub(super) async fn detached(self) {
        let _ = self.state.lifecycle.disconnect(self.lease).await;
        let _ = self.state.handler.detached(self.lease).await;
    }
}

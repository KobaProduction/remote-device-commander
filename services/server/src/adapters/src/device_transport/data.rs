//! Auxiliary WSS admission state: one short-lived, single-use challenge per
//! authenticated control route, never a second independent device identity.

use super::{TransportError, session};
use rdc_protocol_wire::v1;
use rdc_server_application::{
    data_channel::{DataChannelError, DataChannelPolicy},
    routing::{ConnectionLease, VerifiedDevice},
};
use rdc_server_domain::DeviceUuid;
#[cfg(test)]
use std::time::Duration;
use std::{
    collections::BTreeMap,
    sync::Mutex,
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;

const MAX_STREAMS: u32 = 4;
pub(crate) const CHUNK_BYTES: u32 = 65_536;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Waiting,
    Attached,
}

struct TransferReceiver {
    next_offset: u64,
    sender: tokio::sync::mpsc::Sender<v1::TransferChunk>,
}

struct ProxyReceiver {
    request: v1::RequestProxy,
    sender: tokio::sync::mpsc::Sender<v1::ProxyEvent>,
    issued: bool,
    head_seen: bool,
    next_offset: u64,
    last_progress: Instant,
    credit_pending: u32,
    credit_outstanding: u64,
    finished: bool,
}

struct CancelledFile {
    expires: Instant,
    notify: bool,
}

struct CancelledProxy {
    proxy: v1::Uuid,
    stream: v1::Uuid,
    expires: Instant,
    notify: bool,
}

struct UploadSource {
    bytes: Vec<u8>,
    sent: u64,
    acknowledged: u64,
    final_sent: bool,
    ready: bool,
    last_progress: Instant,
    result: Option<tokio::sync::oneshot::Sender<Result<(), TransportError>>>,
}

struct Demand {
    route: ConnectionLease,
    channel: uuid::Uuid,
    nonce: [u8; 32],
    expires: Instant,
    expires_unix_ms: u64,
    phase: Phase,
    files: BTreeMap<uuid::Uuid, TransferReceiver>,
    uploads: BTreeMap<uuid::Uuid, UploadSource>,
    proxies: BTreeMap<uuid::Uuid, ProxyReceiver>,
    cancelled_proxies: BTreeMap<uuid::Uuid, CancelledProxy>,
    cancelled_files: BTreeMap<uuid::Uuid, CancelledFile>,
    last_file_completed: Option<Instant>,
    last_proxy_completed: Option<Instant>,
}

/// In-memory one-use attachment challenges. This adapter never checks or
/// grants a caller's device access: a higher authorized file/proxy use case
/// must admit the consumer before it can request the channel.
#[derive(Default)]
pub struct DataChannelAdmissions {
    demands: Mutex<BTreeMap<DeviceUuid, Demand>>,
    policy: DataChannelPolicy,
}

impl DataChannelAdmissions {
    /// Configure a server-owned auxiliary lifetime policy before startup.
    ///
    /// # Errors
    /// Rejects zero or out-of-budget timeouts and stream limits.
    pub fn with_policy(policy: DataChannelPolicy) -> Result<Self, DataChannelError> {
        Ok(Self {
            demands: Mutex::default(),
            policy: policy.validate()?,
        })
    }

    /// Current validated policy, shared by the HTTP/file gateways and WSS.
    #[must_use]
    pub const fn policy(&self) -> DataChannelPolicy {
        self.policy
    }

    /// Reject extra auxiliary WebSocket upgrades before allocating a session.
    /// Unknown devices and already-consumed challenges cannot open data WSS.
    #[must_use]
    pub fn has_pending(&self, device: DeviceUuid, now: Instant) -> bool {
        self.demands.lock().is_ok_and(|demands| {
            demands
                .get(&device)
                .is_some_and(|entry| entry.phase == Phase::Waiting && entry.expires > now)
        })
    }

    /// Register a demand issued after device/caller authorization by an
    /// application use case. Coalesces concurrent requests on the same route.
    ///
    /// # Errors
    /// Rejects poisoned state or an already attached channel; no new channel
    /// is issued implicitly for an already active session.
    pub fn request(
        &self,
        route: ConnectionLease,
        now: Instant,
    ) -> Result<v1::DataChannelDemand, TransportError> {
        let mut demands = self
            .demands
            .lock()
            .map_err(|_| TransportError::Unavailable)?;
        if let Some(existing) = demands.get(&route.device_uuid)
            && existing.route == route
            && (existing.phase == Phase::Attached || existing.expires > now)
        {
            return Ok(self.as_wire(existing));
        }

        let mut nonce = [0u8; 32];
        nonce[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        nonce[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        let channel = uuid::Uuid::new_v4();
        let expires = now
            .checked_add(self.policy.attach_timeout)
            .ok_or(TransportError::Unavailable)?;
        let expires_unix_ms = SystemTime::now()
            .checked_add(self.policy.attach_timeout)
            .and_then(|deadline| deadline.duration_since(UNIX_EPOCH).ok())
            .and_then(|value| u64::try_from(value.as_millis()).ok())
            .ok_or(TransportError::Unavailable)?;
        let demand = Demand {
            route,
            channel,
            nonce,
            expires,
            expires_unix_ms,
            phase: Phase::Waiting,
            files: BTreeMap::new(),
            uploads: BTreeMap::new(),
            proxies: BTreeMap::new(),
            cancelled_proxies: BTreeMap::new(),
            cancelled_files: BTreeMap::new(),
            last_file_completed: None,
            last_proxy_completed: None,
        };
        let response = self.as_wire(&demand);
        demands.insert(route.device_uuid, demand);
        Ok(response)
    }

    fn as_wire(&self, demand: &Demand) -> v1::DataChannelDemand {
        v1::DataChannelDemand {
            data_channel_uuid: Some(session::wire_uuid(demand.channel)),
            nonce: demand.nonce.to_vec(),
            // Wire UTC expiry is advisory; monotonic server time is authoritative.
            expires_unix_ms: demand.expires_unix_ms,
            max_chunk_bytes: CHUNK_BYTES,
            max_streams: MAX_STREAMS,
            transfer_uuids: demand
                .files
                .keys()
                .copied()
                .map(session::wire_uuid)
                .collect(),
            upload_uuids: demand
                .uploads
                .keys()
                .copied()
                .map(session::wire_uuid)
                .collect(),
            proxy_streams: demand
                .proxies
                .values()
                .map(|proxy| v1::ProxyStreamRef {
                    proxy_session_uuid: proxy.request.proxy_session_uuid.clone(),
                    stream_uuid: proxy.request.stream_uuid.clone(),
                })
                .collect(),
            file_progress_timeout_ms: u32::try_from(self.policy.file_progress_timeout.as_millis())
                .unwrap_or(u32::MAX),
            proxy_idle_timeout_ms: u32::try_from(self.policy.proxy_warm_timeout.as_millis())
                .unwrap_or(u32::MAX),
            http_stream_timeout_ms: u32::try_from(self.policy.http_stream_timeout.as_millis())
                .unwrap_or(u32::MAX),
            close_grace_timeout_ms: u32::try_from(self.policy.close_grace.as_millis())
                .unwrap_or(u32::MAX),
        }
    }

    fn matched(
        demand: &Demand,
        hello: &v1::DataEnvelope,
        now: Instant,
    ) -> Result<ConnectionLease, TransportError> {
        let Some(v1::data_envelope::Payload::Hello(value)) = &hello.payload else {
            return Err(TransportError::InvalidFrame);
        };
        if demand.phase != Phase::Waiting
            || demand.expires <= now
            || hello.control_fence.as_ref() != Some(&session::fence(demand.route))
            || hello.data_channel_uuid.as_ref() != Some(&session::wire_uuid(demand.channel))
            || value.nonce.as_slice().ct_eq(&demand.nonce).unwrap_u8() != 1
        {
            return Err(TransportError::Unauthenticated);
        }
        Ok(demand.route)
    }

    /// Attach one already authorized, device-owned download transfer to the
    /// pending auxiliary challenge. The caller-facing use case must first
    /// verify device access and the `BeginDownload` operation result.
    ///
    /// # Errors
    /// Rejects unknown/duplicate transfers and exhausted stream capacity.
    pub fn request_file(
        &self,
        route: ConnectionLease,
        transfer: uuid::Uuid,
        now: Instant,
    ) -> Result<
        (
            v1::DataChannelDemand,
            tokio::sync::mpsc::Receiver<v1::TransferChunk>,
        ),
        TransportError,
    > {
        if transfer.is_nil() {
            return Err(TransportError::InvalidFrame);
        }
        self.request(route, now)?;
        let mut demands = self
            .demands
            .lock()
            .map_err(|_| TransportError::Unavailable)?;
        let pending = demands
            .get_mut(&route.device_uuid)
            .filter(|pending| {
                pending.route == route && matches!(pending.phase, Phase::Waiting | Phase::Attached)
            })
            .ok_or(TransportError::Unauthenticated)?;
        if pending.files.len() + pending.uploads.len() + pending.proxies.len()
            >= MAX_STREAMS as usize
            || pending.files.contains_key(&transfer)
            || pending.uploads.contains_key(&transfer)
        {
            return Err(TransportError::Unavailable);
        }
        let (sender, receiver) = tokio::sync::mpsc::channel(2);
        pending.files.insert(
            transfer,
            TransferReceiver {
                next_offset: 0,
                sender,
            },
        );
        Ok((self.as_wire(pending), receiver))
    }

    /// Check the transfer stream owner and monotonically acknowledge only
    /// data successfully handed to a bounded in-memory consumer queue.
    /// This ACK is *not* proof of durable file publication or SHA-256 success.
    ///
    /// # Errors
    /// Rejects unadmitted transfers, wrong offset, oversized chunks and
    /// backpressure/closed consumer queues.
    pub fn accept_file(
        &self,
        lease: ConnectionLease,
        channel: &v1::Uuid,
        chunk: &v1::TransferChunk,
    ) -> Result<v1::TransferAck, TransportError> {
        let transfer_id = chunk
            .transfer_uuid
            .as_ref()
            .and_then(|id| uuid::Uuid::from_slice(&id.value).ok())
            .filter(|id| !id.is_nil())
            .ok_or(TransportError::InvalidFrame)?;
        if chunk.data.len() > CHUNK_BYTES as usize || (chunk.data.is_empty() && !chunk.eof) {
            return Err(TransportError::InvalidFrame);
        }
        let mut demands = self
            .demands
            .lock()
            .map_err(|_| TransportError::Unavailable)?;
        let pending = demands
            .get_mut(&lease.device_uuid)
            .filter(|pending| {
                pending.route == lease
                    && pending.phase == Phase::Attached
                    && channel == &session::wire_uuid(pending.channel)
            })
            .ok_or(TransportError::Unauthenticated)?;
        let stream = pending
            .files
            .get_mut(&transfer_id)
            .ok_or(TransportError::InvalidFrame)?;
        if chunk.offset != stream.next_offset {
            return Err(TransportError::InvalidFrame);
        }
        let end = chunk
            .offset
            .checked_add(chunk.data.len() as u64)
            .ok_or(TransportError::InvalidFrame)?;
        stream
            .sender
            .try_send(chunk.clone())
            .map_err(|_| TransportError::Unavailable)?;
        stream.next_offset = end;
        if chunk.eof {
            pending.files.remove(&transfer_id);
            if pending.files.is_empty() && pending.uploads.is_empty() {
                pending.last_file_completed = Some(Instant::now());
            }
        }
        Ok(v1::TransferAck {
            transfer_uuid: Some(session::wire_uuid(transfer_id)),
            acknowledged_offset: end,
        })
    }

    /// Release a rejected, stalled or cancelled file owner. Keep a bounded
    /// tombstone on attached sockets so an in-flight frame from this owner
    /// cannot invalidate unrelated operations before its Cancel is delivered.
    pub fn cancel_file(&self, route: ConnectionLease, transfer: uuid::Uuid) {
        if let Ok(mut demands) = self.demands.lock() {
            let mut remove_demand = false;
            if let Some(pending) = demands.get_mut(&route.device_uuid)
                && pending.route == route
            {
                let removed = pending.files.remove(&transfer).is_some()
                    || pending.uploads.remove(&transfer).is_some();
                if removed && pending.phase == Phase::Attached {
                    let now = Instant::now();
                    pending
                        .cancelled_files
                        .retain(|_, record| record.expires > now);
                    if pending.cancelled_files.len() >= 16
                        && let Some(oldest) = pending
                            .cancelled_files
                            .iter()
                            .min_by_key(|(_, record)| record.expires)
                            .map(|(key, _)| *key)
                    {
                        pending.cancelled_files.remove(&oldest);
                    }
                    pending.cancelled_files.insert(
                        transfer,
                        CancelledFile {
                            expires: now
                                .checked_add(self.policy.file_progress_timeout)
                                .unwrap_or(now),
                            notify: true,
                        },
                    );
                }
                if pending.files.is_empty()
                    && pending.uploads.is_empty()
                    && pending.proxies.is_empty()
                {
                    if pending.phase == Phase::Waiting {
                        remove_demand = true;
                    } else {
                        pending.last_file_completed = Some(Instant::now());
                    }
                }
            }
            if remove_demand {
                demands.remove(&route.device_uuid);
            }
        }
    }

    /// A bounded, one-shot cancellation for a previously admitted file owner.
    /// The tombstone remains until expiry to absorb already-in-flight frames.
    ///
    /// # Errors
    /// Rejects a stale or unrelated auxiliary route.
    pub fn next_file_cancel(
        &self,
        route: ConnectionLease,
        channel: &v1::Uuid,
    ) -> Result<Option<v1::DataStreamCancel>, TransportError> {
        let mut demands = self
            .demands
            .lock()
            .map_err(|_| TransportError::Unavailable)?;
        let pending = demands
            .get_mut(&route.device_uuid)
            .filter(|entry| {
                entry.route == route
                    && entry.phase == Phase::Attached
                    && channel == &session::wire_uuid(entry.channel)
            })
            .ok_or(TransportError::Unauthenticated)?;
        let Some((id, cancelled)) = pending
            .cancelled_files
            .iter_mut()
            .find(|(_, entry)| entry.notify && entry.expires > Instant::now())
        else {
            return Ok(None);
        };
        cancelled.notify = false;
        Ok(Some(v1::DataStreamCancel {
            stream: Some(v1::DataStreamRef {
                owner: Some(v1::data_stream_ref::Owner::TransferUuid(
                    session::wire_uuid(*id),
                )),
            }),
            reason: v1::ErrorCode::Cancelled.into(),
        }))
    }

    /// Distinguish an authenticated late frame belonging to a cancelled file
    /// from an unknown or malicious stream owner.
    #[must_use]
    pub fn is_cancelled_file(
        &self,
        route: ConnectionLease,
        channel: &v1::Uuid,
        transfer: uuid::Uuid,
    ) -> bool {
        self.demands.lock().is_ok_and(|demands| {
            demands.get(&route.device_uuid).is_some_and(|pending| {
                pending.route == route
                    && pending.phase == Phase::Attached
                    && channel == &session::wire_uuid(pending.channel)
                    && pending
                        .cancelled_files
                        .get(&transfer)
                        .is_some_and(|entry| entry.expires > Instant::now())
            })
        })
    }

    /// Register an authorized file upload before the client opens its data WSS.
    /// Data bytes remain bounded in memory, never sent over control WSS.
    ///
    /// # Errors
    /// Denies invalid IDs, excessive input and duplicate/exhausted owners.
    pub fn request_upload(
        &self,
        route: ConnectionLease,
        transfer: uuid::Uuid,
        bytes: Vec<u8>,
        now: Instant,
    ) -> Result<
        (
            v1::DataChannelDemand,
            tokio::sync::oneshot::Receiver<Result<(), TransportError>>,
        ),
        TransportError,
    > {
        if transfer.is_nil() || bytes.len() > 262_144 {
            return Err(TransportError::InvalidFrame);
        }
        self.request(route, now)?;
        let mut demands = self
            .demands
            .lock()
            .map_err(|_| TransportError::Unavailable)?;
        let pending = demands
            .get_mut(&route.device_uuid)
            .filter(|pending| {
                pending.route == route && matches!(pending.phase, Phase::Waiting | Phase::Attached)
            })
            .ok_or(TransportError::Unauthenticated)?;
        if pending.files.len() + pending.uploads.len() + pending.proxies.len()
            >= MAX_STREAMS as usize
            || pending.files.contains_key(&transfer)
            || pending.uploads.contains_key(&transfer)
        {
            return Err(TransportError::Unavailable);
        }
        let (result, receiver) = tokio::sync::oneshot::channel();
        pending.uploads.insert(
            transfer,
            UploadSource {
                bytes,
                sent: 0,
                acknowledged: 0,
                final_sent: false,
                ready: pending.phase == Phase::Waiting,
                last_progress: now,
                result: Some(result),
            },
        );
        Ok((self.as_wire(pending), receiver))
    }

    /// An authenticated data-frame credit confirms that the device processed
    /// a late upload's control admission. Never send file bytes ahead of it.
    ///
    /// # Errors
    /// Rejects wrong route, wrong owner, duplicate grant or excessive credit.
    pub fn accept_upload_credit(
        &self,
        route: ConnectionLease,
        channel: &v1::Uuid,
        transfer: uuid::Uuid,
        credit: u32,
    ) -> Result<(), TransportError> {
        if transfer.is_nil() || !(1..=CHUNK_BYTES).contains(&credit) {
            return Err(TransportError::InvalidFrame);
        }
        let mut demands = self
            .demands
            .lock()
            .map_err(|_| TransportError::Unavailable)?;
        let pending = demands
            .get_mut(&route.device_uuid)
            .filter(|entry| {
                entry.route == route
                    && entry.phase == Phase::Attached
                    && channel == &session::wire_uuid(entry.channel)
            })
            .ok_or(TransportError::Unauthenticated)?;
        let upload = pending
            .uploads
            .get_mut(&transfer)
            .ok_or(TransportError::InvalidFrame)?;
        if upload.ready || upload.sent > 0 {
            return Err(TransportError::InvalidFrame);
        }
        upload.ready = true;
        upload.last_progress = Instant::now();
        Ok(())
    }

    /// Pick one next unacknowledged file block fairly from the admitted
    /// upload set. The caller sends exactly this block over the bound socket;
    /// no retry follows an uncertain send/ACK.
    ///
    /// # Errors
    /// Rejects an unrelated or stale data channel.
    pub fn next_upload_chunk(
        &self,
        lease: ConnectionLease,
        channel: &v1::Uuid,
    ) -> Result<Option<v1::TransferChunk>, TransportError> {
        let mut demands = self
            .demands
            .lock()
            .map_err(|_| TransportError::Unavailable)?;
        let pending = demands
            .get_mut(&lease.device_uuid)
            .filter(|pending| {
                pending.route == lease
                    && pending.phase == Phase::Attached
                    && channel == &session::wire_uuid(pending.channel)
            })
            .ok_or(TransportError::Unauthenticated)?;
        for (id, upload) in &mut pending.uploads {
            if !upload.ready || upload.sent != upload.acknowledged || upload.final_sent {
                continue;
            }
            let start = usize::try_from(upload.sent).map_err(|_| TransportError::InvalidFrame)?;
            let end = start
                .saturating_add(CHUNK_BYTES as usize)
                .min(upload.bytes.len());
            let eof = end == upload.bytes.len();
            let frame = v1::TransferChunk {
                transfer_uuid: Some(session::wire_uuid(*id)),
                offset: upload.sent,
                data: upload.bytes[start..end].to_vec(),
                eof,
            };
            upload.sent = end as u64;
            upload.final_sent = eof;
            return Ok(Some(frame));
        }
        Ok(None)
    }

    /// Accept exactly the outstanding upload ACK, not a guessed transfer or
    /// duplicate/later offset. Completing an upload here releases only the
    /// transport owner; atomic filesystem publication is a separate control
    /// command issued after the caller receives this completion.
    ///
    /// # Errors
    /// Denies unknown, stale or out-of-sequence acknowledgements.
    pub fn accept_upload_ack(
        &self,
        lease: ConnectionLease,
        channel: &v1::Uuid,
        ack: &v1::TransferAck,
        now: Instant,
    ) -> Result<(), TransportError> {
        let id = ack
            .transfer_uuid
            .as_ref()
            .and_then(|uuid| uuid::Uuid::from_slice(&uuid.value).ok())
            .filter(|uuid| !uuid.is_nil())
            .ok_or(TransportError::InvalidFrame)?;
        let mut demands = self
            .demands
            .lock()
            .map_err(|_| TransportError::Unavailable)?;
        let pending = demands
            .get_mut(&lease.device_uuid)
            .filter(|pending| {
                pending.route == lease
                    && pending.phase == Phase::Attached
                    && channel == &session::wire_uuid(pending.channel)
            })
            .ok_or(TransportError::Unauthenticated)?;
        let upload = pending
            .uploads
            .get_mut(&id)
            .ok_or(TransportError::InvalidFrame)?;
        if ack.acknowledged_offset != upload.sent
            || (upload.sent == upload.acknowledged && !upload.final_sent)
        {
            return Err(TransportError::InvalidFrame);
        }
        upload.acknowledged = ack.acknowledged_offset;
        upload.last_progress = now;
        if upload.final_sent {
            if let Some(result) = upload.result.take() {
                let _ = result.send(Ok(()));
            }
            pending.uploads.remove(&id);
            if pending.files.is_empty() && pending.uploads.is_empty() && pending.proxies.is_empty()
            {
                pending.last_file_completed = Some(now);
            }
        }
        Ok(())
    }

    /// Expire independently stalled server-to-device transfers. Ping/pong
    /// and another stream's activity cannot refresh a file progress deadline.
    ///
    /// # Errors
    /// Rejects a stale channel or poisoned admission registry.
    pub fn expire_uploads(
        &self,
        lease: ConnectionLease,
        channel: &v1::Uuid,
        now: Instant,
    ) -> Result<usize, TransportError> {
        let mut demands = self
            .demands
            .lock()
            .map_err(|_| TransportError::Unavailable)?;
        let pending = demands
            .get_mut(&lease.device_uuid)
            .filter(|pending| {
                pending.route == lease
                    && pending.phase == Phase::Attached
                    && channel == &session::wire_uuid(pending.channel)
            })
            .ok_or(TransportError::Unauthenticated)?;
        let stalled: Vec<_> = pending
            .uploads
            .iter()
            .filter_map(|(id, upload)| {
                (now.saturating_duration_since(upload.last_progress)
                    >= self.policy.file_progress_timeout)
                    .then_some(*id)
            })
            .collect();
        for id in &stalled {
            if let Some(mut upload) = pending.uploads.remove(id)
                && let Some(result) = upload.result.take()
            {
                let _ = result.send(Err(TransportError::Unavailable));
            }
        }
        if !stalled.is_empty() && pending.files.is_empty() && pending.uploads.is_empty() {
            pending.last_file_completed = Some(now);
        }
        Ok(stalled.len())
    }

    /// Admit one currently authorized local HTTP/MCP request. Reuse the
    /// already authenticated data socket if it is attached, otherwise ask
    /// the client to dial once through the control channel.
    ///
    /// # Errors
    /// Rejects wrong/missing owner IDs, invalid request form or full budgets.
    pub fn request_http(
        &self,
        route: ConnectionLease,
        request: v1::RequestProxy,
        now: Instant,
    ) -> Result<
        (
            bool,
            v1::DataChannelDemand,
            tokio::sync::mpsc::Receiver<v1::ProxyEvent>,
        ),
        TransportError,
    > {
        let stream = request
            .stream_uuid
            .as_ref()
            .and_then(|id| uuid::Uuid::from_slice(&id.value).ok())
            .filter(|id| !id.is_nil())
            .ok_or(TransportError::InvalidFrame)?;
        let wire_probe = v1::DataEnvelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            data_channel_uuid: Some(session::wire_uuid(uuid::Uuid::new_v4())),
            control_fence: Some(session::fence(route)),
            message_uuid: Some(session::wire_uuid(uuid::Uuid::new_v4())),
            payload: Some(v1::data_envelope::Payload::HttpRequest(request.clone())),
        };
        rdc_protocol_wire::validate_data_envelope(
            &wire_probe,
            rdc_protocol_wire::DecodeLimits::default(),
        )
        .map_err(|_| TransportError::InvalidFrame)?;
        if request
            .proxy_session_uuid
            .as_ref()
            .and_then(|id| uuid::Uuid::from_slice(&id.value).ok())
            .is_none_or(|id| id.is_nil())
            || request.body.len() > CHUNK_BYTES as usize
            || !request.end_of_body
        {
            return Err(TransportError::InvalidFrame);
        }
        self.request(route, now)?;
        let mut demands = self
            .demands
            .lock()
            .map_err(|_| TransportError::Unavailable)?;
        let pending = demands
            .get_mut(&route.device_uuid)
            .filter(|entry| entry.route == route)
            .ok_or(TransportError::Unauthenticated)?;
        if pending.files.len() + pending.uploads.len() + pending.proxies.len()
            >= MAX_STREAMS as usize
            || pending.proxies.contains_key(&stream)
        {
            return Err(TransportError::Unavailable);
        }
        let (sender, receiver) = tokio::sync::mpsc::channel(4);
        let wake = pending.phase == Phase::Waiting;
        pending.proxies.insert(
            stream,
            ProxyReceiver {
                request,
                sender,
                issued: false,
                head_seen: false,
                next_offset: 0,
                last_progress: now,
                credit_pending: 0,
                credit_outstanding: 0,
                finished: false,
            },
        );
        pending.last_file_completed = None;
        pending.last_proxy_completed = None;
        Ok((wake, self.as_wire(pending), receiver))
    }

    /// Select the next independently authorized HTTP stream once, without
    /// replaying side-effecting requests after a lost reply.
    ///
    /// # Errors
    /// Rejects stale/unauthenticated attachment.
    pub fn next_http_request(
        &self,
        lease: ConnectionLease,
        channel: &v1::Uuid,
        now: Instant,
    ) -> Result<Option<v1::RequestProxy>, TransportError> {
        let mut demands = self
            .demands
            .lock()
            .map_err(|_| TransportError::Unavailable)?;
        let pending = demands
            .get_mut(&lease.device_uuid)
            .filter(|entry| {
                entry.route == lease
                    && entry.phase == Phase::Attached
                    && channel == &session::wire_uuid(entry.channel)
            })
            .ok_or(TransportError::Unauthenticated)?;
        if let Some(stream) = pending.proxies.values_mut().find(|entry| !entry.issued) {
            stream.issued = true;
            stream.last_progress = now;
            return Ok(Some(stream.request.clone()));
        }
        Ok(None)
    }

    /// Credit only response bytes already drained by the external HTTP reader.
    /// The outstanding budget is one bounded WSS chunk, per stream.
    ///
    /// # Errors
    /// Rejects a stale stream, invalid credit or an exceeded window.
    pub fn grant_http_credit(
        &self,
        route: ConnectionLease,
        stream: uuid::Uuid,
        bytes: u32,
    ) -> Result<(), TransportError> {
        if bytes == 0 || bytes > CHUNK_BYTES {
            return Err(TransportError::InvalidFrame);
        }
        let mut demands = self
            .demands
            .lock()
            .map_err(|_| TransportError::Unavailable)?;
        let pending = demands
            .get_mut(&route.device_uuid)
            .filter(|entry| entry.route == route)
            .ok_or(TransportError::Unauthenticated)?;
        let entry = pending
            .proxies
            .get_mut(&stream)
            .ok_or(TransportError::InvalidFrame)?;
        if !entry.request.stream_response || !entry.head_seen {
            return Err(TransportError::InvalidFrame);
        }
        if entry.finished {
            return Ok(());
        }
        entry.credit_outstanding = entry
            .credit_outstanding
            .checked_add(u64::from(bytes))
            .filter(|value| *value <= u64::from(CHUNK_BYTES))
            .ok_or(TransportError::InvalidFrame)?;
        entry.credit_pending = entry
            .credit_pending
            .checked_add(bytes)
            .ok_or(TransportError::InvalidFrame)?;
        Ok(())
    }

    /// Dequeue exactly one granted per-stream response credit frame.
    ///
    /// # Errors
    /// Rejects the wrong device, route or auxiliary socket.
    pub fn next_http_credit(
        &self,
        route: ConnectionLease,
        channel: &v1::Uuid,
    ) -> Result<Option<v1::DataStreamCredit>, TransportError> {
        let mut demands = self
            .demands
            .lock()
            .map_err(|_| TransportError::Unavailable)?;
        let pending = demands
            .get_mut(&route.device_uuid)
            .filter(|entry| {
                entry.route == route
                    && entry.phase == Phase::Attached
                    && channel == &session::wire_uuid(entry.channel)
            })
            .ok_or(TransportError::Unauthenticated)?;
        let Some((stream_id, entry)) = pending
            .proxies
            .iter_mut()
            .find(|(_, entry)| entry.credit_pending > 0)
        else {
            return Ok(None);
        };
        let bytes = std::mem::take(&mut entry.credit_pending);
        Ok(Some(v1::DataStreamCredit {
            stream: Some(v1::DataStreamRef {
                owner: Some(v1::data_stream_ref::Owner::Proxy(v1::ProxyStreamRef {
                    proxy_session_uuid: entry.request.proxy_session_uuid.clone(),
                    stream_uuid: Some(session::wire_uuid(*stream_id)),
                })),
            }),
            bytes_available: bytes,
        }))
    }

    /// Validate the response owner, ordered offsets and bounded stream credit
    /// before enqueueing a frame to the authorized HTTP reader.
    ///
    /// # Errors
    /// Rejects unauthenticated channels, wrong owners or invalid offsets.
    pub fn accept_http_event(
        &self,
        lease: ConnectionLease,
        channel: &v1::Uuid,
        event: v1::ProxyEvent,
        now: Instant,
    ) -> Result<(), TransportError> {
        let stream = event
            .stream_uuid
            .as_ref()
            .and_then(|id| uuid::Uuid::from_slice(&id.value).ok())
            .filter(|id| !id.is_nil())
            .ok_or(TransportError::InvalidFrame)?;
        let mut demands = self
            .demands
            .lock()
            .map_err(|_| TransportError::Unavailable)?;
        let pending = demands
            .get_mut(&lease.device_uuid)
            .filter(|entry| {
                entry.route == lease
                    && entry.phase == Phase::Attached
                    && channel == &session::wire_uuid(entry.channel)
            })
            .ok_or(TransportError::Unauthenticated)?;
        if !pending.proxies.contains_key(&stream) {
            return match pending.cancelled_proxies.get(&stream) {
                Some(cancelled)
                    if cancelled.expires > now
                        && event.proxy_session_uuid.as_ref() == Some(&cancelled.proxy) =>
                {
                    Ok(())
                }
                _ => Err(TransportError::InvalidFrame),
            };
        }
        let target = pending
            .proxies
            .get_mut(&stream)
            .ok_or(TransportError::InvalidFrame)?;
        if !target.issued
            || target.finished
            || target.request.proxy_session_uuid != event.proxy_session_uuid
        {
            return Err(TransportError::InvalidFrame);
        }
        let done = match event.event.as_ref().ok_or(TransportError::InvalidFrame)? {
            v1::proxy_event::Event::Head(_) if !target.head_seen => {
                target.head_seen = true;
                false
            }
            v1::proxy_event::Event::Body(body)
                if target.head_seen
                    && body.offset == target.next_offset
                    && body.data.len() <= CHUNK_BYTES as usize =>
            {
                let next = target
                    .next_offset
                    .checked_add(body.data.len() as u64)
                    .ok_or(TransportError::InvalidFrame)?;
                if target.request.stream_response {
                    if body.data.len() as u64 > target.credit_outstanding {
                        return Err(TransportError::InvalidFrame);
                    }
                    target.credit_outstanding -= body.data.len() as u64;
                } else if next > 1_048_576 {
                    return Err(TransportError::InvalidFrame);
                }
                target.next_offset = next;
                false
            }
            v1::proxy_event::Event::Complete(_) if target.head_seen => true,
            v1::proxy_event::Event::Failure(_) => true,
            _ => return Err(TransportError::InvalidFrame),
        };
        if target.sender.try_send(event).is_err() {
            // The HTTP consumer has disconnected or exhausted its bounded
            // queue: cancel only this stream, never the shared data socket.
            self.record_cancel(pending, stream, now);
            return Ok(());
        }
        target.last_progress = now;
        if done {
            if target.request.stream_response {
                target.finished = true;
            } else {
                pending.proxies.remove(&stream);
                if pending.proxies.is_empty() {
                    pending.last_proxy_completed = Some(now);
                }
            }
        }
        Ok(())
    }

    fn record_cancel(&self, pending: &mut Demand, stream: uuid::Uuid, now: Instant) {
        let Some(receiver) = pending.proxies.remove(&stream) else {
            return;
        };
        pending
            .cancelled_proxies
            .retain(|_, record| record.expires > now);
        if pending.cancelled_proxies.len() >= 16
            && let Some(oldest) = pending
                .cancelled_proxies
                .iter()
                .min_by_key(|(_, record)| record.expires)
                .map(|(key, _)| *key)
        {
            pending.cancelled_proxies.remove(&oldest);
        }
        if let (Some(proxy), Some(stream_id)) = (
            receiver.request.proxy_session_uuid,
            receiver.request.stream_uuid,
        ) {
            pending.cancelled_proxies.insert(
                stream,
                CancelledProxy {
                    proxy,
                    stream: stream_id,
                    expires: now
                        .checked_add(self.policy.http_stream_timeout)
                        .unwrap_or(now),
                    notify: receiver.issued && !receiver.finished,
                },
            );
        }
    }

    /// Get a bounded owner-scoped cancellation for the currently attached
    /// data socket. An unknown data stream never receives an open authority.
    ///
    /// # Errors
    /// Rejects a stale or invalid auxiliary connection.
    pub fn next_http_cancel(
        &self,
        lease: ConnectionLease,
        channel: &v1::Uuid,
    ) -> Result<Option<v1::DataStreamCancel>, TransportError> {
        let mut demands = self
            .demands
            .lock()
            .map_err(|_| TransportError::Unavailable)?;
        let pending = demands
            .get_mut(&lease.device_uuid)
            .filter(|entry| {
                entry.route == lease
                    && entry.phase == Phase::Attached
                    && channel == &session::wire_uuid(entry.channel)
            })
            .ok_or(TransportError::Unauthenticated)?;
        let Some(cancelled) = pending
            .cancelled_proxies
            .values_mut()
            .find(|entry| entry.notify)
        else {
            return Ok(None);
        };
        cancelled.notify = false;
        Ok(Some(v1::DataStreamCancel {
            stream: Some(v1::DataStreamRef {
                owner: Some(v1::data_stream_ref::Owner::Proxy(v1::ProxyStreamRef {
                    proxy_session_uuid: Some(cancelled.proxy.clone()),
                    stream_uuid: Some(cancelled.stream.clone()),
                })),
            }),
            reason: v1::ErrorCode::Cancelled.into(),
        }))
    }

    /// Expire silent/orphaned HTTP/SSE streams without treating WebSocket
    /// ping/pong or unrelated transfers as useful stream progress.
    ///
    /// # Errors
    /// Rejects an unrelated auxiliary channel or poisoned admission lock.
    pub fn expire_http(
        &self,
        lease: ConnectionLease,
        channel: &v1::Uuid,
        now: Instant,
    ) -> Result<usize, TransportError> {
        let mut demands = self
            .demands
            .lock()
            .map_err(|_| TransportError::Unavailable)?;
        let pending = demands
            .get_mut(&lease.device_uuid)
            .filter(|entry| {
                entry.route == lease
                    && entry.phase == Phase::Attached
                    && channel == &session::wire_uuid(entry.channel)
            })
            .ok_or(TransportError::Unauthenticated)?;
        let expired: Vec<_> = pending
            .proxies
            .iter()
            .filter_map(|(id, entry)| {
                (now.saturating_duration_since(entry.last_progress)
                    >= self.policy.http_stream_timeout)
                    .then_some(*id)
            })
            .collect();
        for id in &expired {
            self.record_cancel(pending, *id, now);
        }
        if !expired.is_empty() && pending.proxies.is_empty() {
            pending.last_proxy_completed = Some(now);
        }
        Ok(expired.len())
    }

    /// Cancel one caller-owned HTTP stream without dropping other workloads.
    pub fn cancel_http(&self, route: ConnectionLease, stream: uuid::Uuid, now: Instant) {
        if let Ok(mut demands) = self.demands.lock()
            && let Some(pending) = demands.get_mut(&route.device_uuid)
            && pending.route == route
        {
            self.record_cancel(pending, stream, now);
            if pending.proxies.is_empty() {
                pending.last_proxy_completed = Some(now);
            }
            if pending.proxies.is_empty()
                && pending.uploads.is_empty()
                && pending.files.is_empty()
                && pending.phase == Phase::Waiting
            {
                demands.remove(&route.device_uuid);
            }
        }
    }

    /// Preview only an outstanding matching nonce/fence; the TLS session
    /// and device registry must be checked before consuming this challenge.
    ///
    /// # Errors
    /// Rejects wrong device, route, nonce, expired challenge or replay.
    pub fn candidate_route(
        &self,
        peer: VerifiedDevice,
        hello: &v1::DataEnvelope,
        now: Instant,
    ) -> Result<ConnectionLease, TransportError> {
        let demands = self
            .demands
            .lock()
            .map_err(|_| TransportError::Unavailable)?;
        let pending = demands
            .get(&peer.device_uuid)
            .ok_or(TransportError::Unauthenticated)?;
        Self::matched(pending, hello, now)
    }

    /// Atomically consume a validated challenge; duplicated attaches fail.
    ///
    /// # Errors
    /// Rejects stale, mismatched or previously consumed challenges.
    pub fn attach(
        &self,
        peer: VerifiedDevice,
        hello: &v1::DataEnvelope,
        now: Instant,
    ) -> Result<ConnectionLease, TransportError> {
        let mut demands = self
            .demands
            .lock()
            .map_err(|_| TransportError::Unavailable)?;
        let pending = demands
            .get_mut(&peer.device_uuid)
            .ok_or(TransportError::Unauthenticated)?;
        let lease = Self::matched(pending, hello, now)?;
        pending.phase = Phase::Attached;
        for upload in pending.uploads.values_mut() {
            upload.ready = true;
            upload.last_progress = now;
        }
        Ok(lease)
    }

    /// Verify an attached channel before every routed data frame.
    ///
    /// # Errors
    /// Rejects an old, unrelated or disconnected channel.
    pub fn attached(
        &self,
        route: ConnectionLease,
        channel: &v1::Uuid,
    ) -> Result<(), TransportError> {
        let demands = self
            .demands
            .lock()
            .map_err(|_| TransportError::Unavailable)?;
        let pending = demands
            .get(&route.device_uuid)
            .ok_or(TransportError::Unauthenticated)?;
        if pending.route != route
            || pending.phase != Phase::Attached
            || channel != &session::wire_uuid(pending.channel)
        {
            return Err(TransportError::Unauthenticated);
        }
        Ok(())
    }

    /// A completed file-only channel can sleep after flushing its ACKs.
    /// A file-only link closes after two seconds; an HTTP proxy link can
    /// stay warm for up to five minutes after its last completed request.
    #[must_use]
    pub fn file_only_idle(&self, route: ConnectionLease, channel: &v1::Uuid, now: Instant) -> bool {
        self.demands.lock().is_ok_and(|demands| {
            demands.get(&route.device_uuid).is_some_and(|pending| {
                pending.route == route
                    && pending.phase == Phase::Attached
                    && channel == &session::wire_uuid(pending.channel)
                    && pending.files.is_empty()
                    && pending.uploads.is_empty()
                    && pending.proxies.is_empty()
                    && pending.last_proxy_completed.map_or_else(
                        || {
                            pending.last_file_completed.is_some_and(|completed| {
                                now.saturating_duration_since(completed) >= self.policy.close_grace
                            })
                        },
                        |completed| {
                            now.saturating_duration_since(completed)
                                >= self.policy.proxy_warm_timeout
                        },
                    )
            })
        })
    }

    /// Close only the matching auxiliary channel; stale disconnects cannot
    /// erase a newly issued demand for a replacement control generation.
    pub fn detach(&self, route: ConnectionLease, channel: &v1::Uuid) {
        if let Ok(mut demands) = self.demands.lock()
            && demands.get(&route.device_uuid).is_some_and(|pending| {
                pending.route == route
                    && channel == &session::wire_uuid(pending.channel)
                    && pending.phase == Phase::Attached
            })
        {
            demands.remove(&route.device_uuid);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rdc_server_domain::{
        DeviceUuid, KeyFingerprint,
        route::{ConnectionUuid, DeviceBootUuid, ServerEpochUuid},
    };

    fn lease(generation: u64) -> Result<ConnectionLease, Box<dyn std::error::Error>> {
        Ok(ConnectionLease {
            device_uuid: DeviceUuid::new(uuid::Uuid::from_u128(1))?,
            boot_uuid: DeviceBootUuid::new(uuid::Uuid::from_u128(2))?,
            connection_uuid: ConnectionUuid::new(uuid::Uuid::from_u128(3))?,
            server_epoch_uuid: ServerEpochUuid::new(uuid::Uuid::from_u128(4))?,
            generation,
        })
    }

    fn peer(route: ConnectionLease) -> VerifiedDevice {
        VerifiedDevice {
            device_uuid: route.device_uuid,
            key: KeyFingerprint::new([42; 32]),
            expires_unix_ms: u64::MAX,
        }
    }

    fn hello(demand: &v1::DataChannelDemand, route: ConnectionLease) -> v1::DataEnvelope {
        v1::DataEnvelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            data_channel_uuid: demand.data_channel_uuid.clone(),
            control_fence: Some(session::fence(route)),
            message_uuid: Some(session::wire_uuid(uuid::Uuid::new_v4())),
            payload: Some(v1::data_envelope::Payload::Hello(v1::DataChannelHello {
                nonce: demand.nonce.clone(),
            })),
        }
    }

    #[tokio::test]
    async fn authorized_upload_chunks_wait_for_matching_ack_before_next_frame()
    -> Result<(), Box<dyn std::error::Error>> {
        let admissions = DataChannelAdmissions::default();
        let route = lease(1)?;
        let now = Instant::now();
        let transfer = uuid::Uuid::new_v4();
        let content = vec![0x81; 70_000];
        let (demand, completion) =
            admissions.request_upload(route, transfer, content.clone(), now)?;
        assert!(demand.transfer_uuids.is_empty());
        assert_eq!(demand.upload_uuids, vec![session::wire_uuid(transfer)]);
        let channel = demand
            .data_channel_uuid
            .clone()
            .ok_or("missing data channel")?;
        admissions.attach(peer(route), &hello(&demand, route), now)?;
        let first = admissions
            .next_upload_chunk(route, &channel)?
            .ok_or("missing first chunk")?;
        assert_eq!(first.data.len(), 65_536);
        assert!(!first.eof);
        assert!(admissions.next_upload_chunk(route, &channel)?.is_none());
        assert_eq!(
            admissions.accept_upload_ack(
                route,
                &channel,
                &v1::TransferAck {
                    transfer_uuid: Some(session::wire_uuid(transfer)),
                    acknowledged_offset: 12,
                },
                now
            ),
            Err(TransportError::InvalidFrame)
        );
        admissions.accept_upload_ack(
            route,
            &channel,
            &v1::TransferAck {
                transfer_uuid: Some(session::wire_uuid(transfer)),
                acknowledged_offset: 65_536,
            },
            now + Duration::from_secs(1),
        )?;
        let second = admissions
            .next_upload_chunk(route, &channel)?
            .ok_or("missing final chunk")?;
        assert_eq!(second.offset, 65_536);
        assert_eq!(second.data, content[65_536..]);
        assert!(second.eof);
        admissions.accept_upload_ack(
            route,
            &channel,
            &v1::TransferAck {
                transfer_uuid: Some(session::wire_uuid(transfer)),
                acknowledged_offset: content.len() as u64,
            },
            now + Duration::from_secs(2),
        )?;
        assert_eq!(completion.await?, Ok(()));
        assert!(admissions.next_upload_chunk(route, &channel)?.is_none());
        assert!(admissions.file_only_idle(route, &channel, now + Duration::from_secs(5)));
        Ok(())
    }

    #[tokio::test]
    async fn upload_stall_expires_after_ten_seconds_without_progress()
    -> Result<(), Box<dyn std::error::Error>> {
        let admissions = DataChannelAdmissions::default();
        let route = lease(1)?;
        let start = Instant::now();
        let transfer = uuid::Uuid::new_v4();
        let (demand, completion) =
            admissions.request_upload(route, transfer, vec![9; 70_000], start)?;
        let channel = demand.data_channel_uuid.clone().ok_or("missing channel")?;
        admissions.attach(peer(route), &hello(&demand, route), start)?;
        assert!(admissions.next_upload_chunk(route, &channel)?.is_some());
        assert_eq!(
            admissions.expire_uploads(route, &channel, start + Duration::from_secs(9))?,
            0
        );
        assert_eq!(
            admissions.expire_uploads(route, &channel, start + Duration::from_secs(10))?,
            1
        );
        assert_eq!(completion.await?, Err(TransportError::Unavailable));
        assert!(admissions.next_upload_chunk(route, &channel)?.is_none());
        assert!(admissions.file_only_idle(route, &channel, start + Duration::from_secs(12)));
        Ok(())
    }

    #[tokio::test]
    async fn streamed_http_uses_bounded_receiver_credit_and_independent_cancellation()
    -> Result<(), Box<dyn std::error::Error>> {
        let admissions = DataChannelAdmissions::default();
        let route = lease(1)?;
        let now = Instant::now();
        let proxy = uuid::Uuid::new_v4();
        let stream = uuid::Uuid::new_v4();
        let request = v1::RequestProxy {
            proxy_session_uuid: Some(session::wire_uuid(proxy)),
            stream_uuid: Some(session::wire_uuid(stream)),
            method: "GET".into(),
            relative_path: "/mcp".into(),
            headers: Vec::new(),
            body: Vec::new(),
            end_of_body: true,
            stream_response: true,
        };
        let (_, demand, mut receiver) = admissions.request_http(route, request, now)?;
        let channel = demand.data_channel_uuid.clone().ok_or("no data channel")?;
        admissions.attach(peer(route), &hello(&demand, route), now)?;
        assert!(
            admissions
                .next_http_request(route, &channel, now)?
                .is_some()
        );
        let event = |kind| v1::ProxyEvent {
            proxy_session_uuid: Some(session::wire_uuid(proxy)),
            stream_uuid: Some(session::wire_uuid(stream)),
            event: Some(kind),
        };
        admissions.accept_http_event(
            route,
            &channel,
            event(v1::proxy_event::Event::Head(v1::ProxyResponseHead {
                status: 200,
                headers: vec![v1::Header {
                    name: "content-type".into(),
                    value: "text/event-stream".into(),
                }],
            })),
            now,
        )?;
        assert!(receiver.try_recv().is_ok());
        admissions.grant_http_credit(route, stream, 65_536)?;
        let credit = admissions
            .next_http_credit(route, &channel)?
            .ok_or("missing initial receiver credit")?;
        assert_eq!(credit.bytes_available, 65_536);
        assert_eq!(
            credit.stream.and_then(|reference| reference.owner),
            Some(v1::data_stream_ref::Owner::Proxy(v1::ProxyStreamRef {
                proxy_session_uuid: Some(session::wire_uuid(proxy)),
                stream_uuid: Some(session::wire_uuid(stream)),
            }))
        );
        assert!(admissions.next_http_credit(route, &channel)?.is_none());
        for index in 0..18_u64 {
            admissions.accept_http_event(
                route,
                &channel,
                event(v1::proxy_event::Event::Body(v1::ProxyBodyChunk {
                    offset: index * 65_536,
                    data: vec![b'x'; 65_536],
                })),
                now + Duration::from_millis(index + 1),
            )?;
            let body = receiver
                .try_recv()
                .map_err(|_| "body never reached reader")?;
            assert!(matches!(body.event, Some(v1::proxy_event::Event::Body(_))));
            admissions.grant_http_credit(route, stream, 65_536)?;
            let next = admissions
                .next_http_credit(route, &channel)?
                .ok_or("missing replenished credit")?;
            assert_eq!(next.bytes_available, 65_536);
        }
        drop(receiver);
        admissions.cancel_http(route, stream, now + Duration::from_secs(1));
        assert!(admissions.next_http_cancel(route, &channel)?.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn cancelled_proxy_stream_late_frames_do_not_disrupt_another_stream()
    -> Result<(), Box<dyn std::error::Error>> {
        let admissions = DataChannelAdmissions::default();
        let route = lease(1)?;
        let now = Instant::now();
        let proxy_id = uuid::Uuid::new_v4();
        let stopped = uuid::Uuid::new_v4();
        let ongoing = uuid::Uuid::new_v4();
        let request = |stream| v1::RequestProxy {
            proxy_session_uuid: Some(session::wire_uuid(proxy_id)),
            stream_uuid: Some(session::wire_uuid(stream)),
            method: "GET".into(),
            relative_path: "/events".into(),
            headers: Vec::new(),
            body: Vec::new(),
            end_of_body: true,
            stream_response: false,
        };
        let (_, demand, _cancelled_receiver) =
            admissions.request_http(route, request(stopped), now)?;
        let (_, _, mut live_receiver) = admissions.request_http(route, request(ongoing), now)?;
        let channel = demand.data_channel_uuid.ok_or("channel missing")?;
        let current_hello = hello(
            &v1::DataChannelDemand {
                data_channel_uuid: Some(channel.clone()),
                ..demand
            },
            route,
        );
        admissions.attach(peer(route), &current_hello, now)?;
        assert!(
            admissions
                .next_http_request(route, &channel, now)?
                .is_some()
        );
        assert!(
            admissions
                .next_http_request(route, &channel, now)?
                .is_some()
        );
        admissions.cancel_http(route, stopped, now + Duration::from_secs(1));
        let event = |stream, content| v1::ProxyEvent {
            proxy_session_uuid: Some(session::wire_uuid(proxy_id)),
            stream_uuid: Some(session::wire_uuid(stream)),
            event: Some(content),
        };
        let late = event(
            stopped,
            v1::proxy_event::Event::Head(v1::ProxyResponseHead {
                status: 200,
                headers: Vec::new(),
            }),
        );
        assert_eq!(
            admissions.accept_http_event(route, &channel, late, now + Duration::from_secs(2)),
            Ok(())
        );
        let pending_cancel = admissions
            .next_http_cancel(route, &channel)?
            .ok_or("cancel not queued")?;
        assert_eq!(
            pending_cancel.stream.and_then(|stream| stream.owner),
            Some(v1::data_stream_ref::Owner::Proxy(v1::ProxyStreamRef {
                proxy_session_uuid: Some(session::wire_uuid(proxy_id)),
                stream_uuid: Some(session::wire_uuid(stopped)),
            }))
        );
        assert!(admissions.next_http_cancel(route, &channel)?.is_none());
        admissions.accept_http_event(
            route,
            &channel,
            event(
                ongoing,
                v1::proxy_event::Event::Head(v1::ProxyResponseHead {
                    status: 200,
                    headers: Vec::new(),
                }),
            ),
            now + Duration::from_secs(3),
        )?;
        assert!(live_receiver.try_recv().is_ok());
        assert!(!admissions.file_only_idle(route, &channel, now + Duration::from_secs(4)));
        Ok(())
    }

    #[tokio::test]
    #[expect(
        clippy::too_many_lines,
        reason = "This test exercises multiple admitted HTTP streams, ordered responses and warm-idle races in one connected fixture"
    )]
    async fn proxy_streams_reuse_one_attached_data_socket_and_sleep_after_warm_idle()
    -> Result<(), Box<dyn std::error::Error>> {
        let admissions = DataChannelAdmissions::default();
        let route = lease(1)?;
        let now = Instant::now();
        let proxy = uuid::Uuid::new_v4();
        let first = uuid::Uuid::new_v4();
        let request = |stream| v1::RequestProxy {
            proxy_session_uuid: Some(session::wire_uuid(proxy)),
            stream_uuid: Some(session::wire_uuid(stream)),
            method: "GET".into(),
            relative_path: "/health".into(),
            headers: Vec::new(),
            body: Vec::new(),
            end_of_body: true,
            stream_response: false,
        };
        let head = |stream| v1::ProxyEvent {
            proxy_session_uuid: Some(session::wire_uuid(proxy)),
            stream_uuid: Some(session::wire_uuid(stream)),
            event: Some(v1::proxy_event::Event::Head(v1::ProxyResponseHead {
                status: 200,
                headers: Vec::new(),
            })),
        };
        let (wake, demand, mut receiver) = admissions.request_http(route, request(first), now)?;
        assert!(wake);
        assert_eq!(demand.proxy_streams.len(), 1);
        let channel = demand.data_channel_uuid.clone().ok_or("missing channel")?;
        admissions.attach(peer(route), &hello(&demand, route), now)?;
        let issued = admissions
            .next_http_request(route, &channel, now)?
            .ok_or("not dispatched")?;
        assert_eq!(issued.stream_uuid, Some(session::wire_uuid(first)));
        assert!(
            admissions
                .next_http_request(route, &channel, now)?
                .is_none()
        );
        admissions.accept_http_event(route, &channel, head(first), now)?;
        let body = v1::ProxyEvent {
            proxy_session_uuid: Some(session::wire_uuid(proxy)),
            stream_uuid: Some(session::wire_uuid(first)),
            event: Some(v1::proxy_event::Event::Body(v1::ProxyBodyChunk {
                offset: 0,
                data: b"hello".to_vec(),
            })),
        };
        admissions.accept_http_event(route, &channel, body.clone(), now)?;
        assert_eq!(
            receiver.try_recv()?.event,
            Some(v1::proxy_event::Event::Head(v1::ProxyResponseHead {
                status: 200,
                headers: Vec::new(),
            }))
        );
        assert_eq!(receiver.try_recv()?.event, body.event);
        assert_eq!(
            admissions.accept_http_event(
                route,
                &channel,
                v1::ProxyEvent {
                    proxy_session_uuid: Some(session::wire_uuid(proxy)),
                    stream_uuid: Some(session::wire_uuid(first)),
                    event: Some(v1::proxy_event::Event::Body(v1::ProxyBodyChunk {
                        offset: 0,
                        data: b"duplicate".to_vec(),
                    })),
                },
                now
            ),
            Err(TransportError::InvalidFrame)
        );
        let done = |stream| v1::ProxyEvent {
            proxy_session_uuid: Some(session::wire_uuid(proxy)),
            stream_uuid: Some(session::wire_uuid(stream)),
            event: Some(v1::proxy_event::Event::Complete(v1::Empty {})),
        };
        admissions.accept_http_event(route, &channel, done(first), now)?;
        assert!(!admissions.file_only_idle(route, &channel, now + Duration::from_mins(4)));
        let second = uuid::Uuid::new_v4();
        let (second_wake, same, _second_rx) =
            admissions.request_http(route, request(second), now + Duration::from_secs(4))?;
        assert!(!second_wake);
        assert_eq!(same.data_channel_uuid, Some(channel.clone()));
        assert_eq!(
            admissions
                .next_http_request(route, &channel, now + Duration::from_secs(4))?
                .ok_or("second stream not issued")?
                .stream_uuid,
            Some(session::wire_uuid(second))
        );
        admissions.accept_http_event(
            route,
            &channel,
            head(second),
            now + Duration::from_secs(4),
        )?;
        admissions.accept_http_event(
            route,
            &channel,
            done(second),
            now + Duration::from_secs(4),
        )?;
        assert!(!admissions.file_only_idle(route, &channel, now + Duration::from_secs(303)));
        assert!(admissions.file_only_idle(route, &channel, now + Duration::from_secs(304)));
        Ok(())
    }

    #[test]
    fn completed_file_only_socket_becomes_idle_after_ack_grace()
    -> Result<(), Box<dyn std::error::Error>> {
        let admissions = DataChannelAdmissions::default();
        let route = lease(1)?;
        let start = Instant::now();
        let transfer = uuid::Uuid::new_v4();
        let (demand, mut received) = admissions.request_file(route, transfer, start)?;
        let hello = hello(&demand, route);
        assert_eq!(admissions.attach(peer(route), &hello, start)?, route);
        let channel = demand.data_channel_uuid.ok_or("missing data channel")?;
        let ack = admissions.accept_file(
            route,
            &channel,
            &v1::TransferChunk {
                transfer_uuid: Some(session::wire_uuid(transfer)),
                offset: 0,
                data: vec![0, 255, 128],
                eof: true,
            },
        )?;
        assert_eq!(ack.acknowledged_offset, 3);
        assert_eq!(received.try_recv()?.data, vec![0, 255, 128]);
        assert!(!admissions.file_only_idle(route, &channel, start));
        assert!(admissions.file_only_idle(
            route,
            &channel,
            Instant::now() + Duration::from_secs(3),
        ));
        Ok(())
    }

    #[test]
    fn cancelled_dial_cannot_open_data_socket() -> Result<(), Box<dyn std::error::Error>> {
        let admissions = DataChannelAdmissions::default();
        let route = lease(1)?;
        let transfer = uuid::Uuid::new_v4();
        let start = Instant::now();
        let (demand, _receiver) = admissions.request_file(route, transfer, start)?;
        assert!(admissions.has_pending(route.device_uuid, start));
        admissions.cancel_file(route, transfer);
        assert!(!admissions.has_pending(route.device_uuid, start));
        assert_eq!(
            admissions.attach(peer(route), &hello(&demand, route), start),
            Err(TransportError::Unauthenticated)
        );
        Ok(())
    }

    #[tokio::test]
    async fn custom_policy_controls_wire_timers_and_real_expiration()
    -> Result<(), Box<dyn std::error::Error>> {
        let policy = DataChannelPolicy {
            attach_timeout: Duration::from_secs(4),
            file_progress_timeout: Duration::from_secs(3),
            http_stream_timeout: Duration::from_secs(9),
            proxy_warm_timeout: Duration::from_secs(7),
            close_grace: Duration::from_secs(1),
            ..DataChannelPolicy::default()
        };
        let admissions =
            DataChannelAdmissions::with_policy(policy).map_err(|error| format!("{error:?}"))?;
        let route = lease(1)?;
        let now = Instant::now();
        let transfer = uuid::Uuid::new_v4();
        let (demand, completed) =
            admissions.request_upload(route, transfer, vec![42; 65_537], now)?;
        assert_eq!(demand.file_progress_timeout_ms, 3_000);
        assert_eq!(demand.proxy_idle_timeout_ms, 7_000);
        assert_eq!(demand.http_stream_timeout_ms, 9_000);
        assert_eq!(demand.close_grace_timeout_ms, 1_000);
        let channel = demand.data_channel_uuid.clone().ok_or("missing channel")?;
        admissions.attach(peer(route), &hello(&demand, route), now)?;
        assert!(admissions.next_upload_chunk(route, &channel)?.is_some());
        assert_eq!(
            admissions.expire_uploads(route, &channel, now + Duration::from_millis(2_999))?,
            0
        );
        assert_eq!(
            admissions.expire_uploads(route, &channel, now + Duration::from_secs(3))?,
            1
        );
        assert_eq!(completed.await?, Err(TransportError::Unavailable));
        assert!(admissions.file_only_idle(route, &channel, now + Duration::from_secs(4)));
        Ok(())
    }

    #[test]
    fn cancelled_file_stays_scoped_and_notifies_attached_socket()
    -> Result<(), Box<dyn std::error::Error>> {
        let data = DataChannelAdmissions::default();
        let route = lease(1)?;
        let now = Instant::now();
        let cancelled = uuid::Uuid::new_v4();
        let survivor = uuid::Uuid::new_v4();
        let (demand, _first) = data.request_file(route, cancelled, now)?;
        let (_next, mut receiver) = data.request_file(route, survivor, now)?;
        let channel = demand.data_channel_uuid.clone().ok_or("missing channel")?;
        data.attach(peer(route), &hello(&demand, route), now)?;
        data.cancel_file(route, cancelled);
        let request = data
            .next_file_cancel(route, &channel)?
            .ok_or("cancelled file never sent to client")?;
        assert_eq!(
            request.stream,
            Some(v1::DataStreamRef {
                owner: Some(v1::data_stream_ref::Owner::TransferUuid(
                    session::wire_uuid(cancelled)
                )),
            })
        );
        assert_eq!(request.reason, i32::from(v1::ErrorCode::Cancelled));
        assert!(data.is_cancelled_file(route, &channel, cancelled));
        assert!(!data.is_cancelled_file(route, &channel, survivor));
        assert!(data.next_file_cancel(route, &channel)?.is_none());

        let part = v1::TransferChunk {
            transfer_uuid: Some(session::wire_uuid(survivor)),
            offset: 0,
            data: vec![1, 2, 3],
            eof: true,
        };
        let ack = data.accept_file(route, &channel, &part)?;
        assert_eq!(ack.acknowledged_offset, 3);
        assert_eq!(receiver.try_recv()?.data, part.data);
        Ok(())
    }

    #[test]
    fn attached_data_socket_admits_new_bounded_file_owners_without_redial()
    -> Result<(), Box<dyn std::error::Error>> {
        let admissions = DataChannelAdmissions::default();
        let route = lease(1)?;
        let now = Instant::now();
        let initial = uuid::Uuid::new_v4();
        let (demand, _download) = admissions.request_file(route, initial, now)?;
        let channel = demand.data_channel_uuid.clone().ok_or("missing channel")?;
        admissions.attach(peer(route), &hello(&demand, route), now)?;

        let next = uuid::Uuid::new_v4();
        let (updated, _download) =
            admissions.request_file(route, next, now + Duration::from_secs(1))?;
        assert_eq!(updated.data_channel_uuid, Some(channel.clone()));
        assert_eq!(updated.nonce, demand.nonce);
        assert!(updated.transfer_uuids.contains(&session::wire_uuid(next)));

        let upload = uuid::Uuid::new_v4();
        let (updated, _done) = admissions.request_upload(
            route,
            upload,
            vec![1, 2, 3],
            now + Duration::from_secs(1),
        )?;
        assert_eq!(updated.data_channel_uuid, Some(channel.clone()));
        assert!(updated.upload_uuids.contains(&session::wire_uuid(upload)));
        assert_eq!(updated.transfer_uuids.len(), 2);
        assert!(admissions.next_upload_chunk(route, &channel)?.is_none());
        admissions.accept_upload_credit(route, &channel, upload, CHUNK_BYTES)?;
        assert_eq!(
            admissions
                .next_upload_chunk(route, &channel)?
                .ok_or("credited upload was not dispatched")?
                .data,
            vec![1, 2, 3]
        );
        assert_eq!(
            admissions.accept_upload_credit(route, &channel, upload, CHUNK_BYTES),
            Err(TransportError::InvalidFrame)
        );
        Ok(())
    }

    #[test]
    fn legitimate_demand_attaches_once_and_replays_fail() -> Result<(), Box<dyn std::error::Error>>
    {
        let admissions = DataChannelAdmissions::default();
        let lease = lease(1)?;
        let now = Instant::now();
        let demand = admissions.request(lease, now)?;
        let second = admissions.request(lease, now)?;
        assert_eq!(second, demand);
        let hello = hello(&demand, lease);
        assert_eq!(admissions.attach(peer(lease), &hello, now)?, lease);
        assert_eq!(
            admissions.attach(peer(lease), &hello, now),
            Err(TransportError::Unauthenticated)
        );
        Ok(())
    }

    #[test]
    fn wrong_nonce_route_key_and_stale_completion_are_denied()
    -> Result<(), Box<dyn std::error::Error>> {
        let admissions = DataChannelAdmissions::default();
        let lease = lease(1)?;
        let now = Instant::now();
        let demand = admissions.request(lease, now)?;
        let mut wrong = hello(&demand, lease);
        if let Some(v1::data_envelope::Payload::Hello(value)) = wrong.payload.as_mut() {
            value.nonce[0] ^= 0x01;
        }
        assert_eq!(
            admissions.attach(peer(lease), &wrong, now),
            Err(TransportError::Unauthenticated)
        );
        let mut wrong_route = hello(&demand, lease);
        wrong_route.control_fence = Some(session::fence(self::lease(2)?));
        assert_eq!(
            admissions.attach(peer(lease), &wrong_route, now),
            Err(TransportError::Unauthenticated)
        );
        assert_eq!(
            admissions.attach(
                peer(lease),
                &hello(&demand, lease),
                now + admissions.policy().attach_timeout
            ),
            Err(TransportError::Unauthenticated)
        );
        let replacement = self::lease(2)?;
        let new_demand =
            admissions.request(replacement, now + admissions.policy().attach_timeout)?;
        assert_ne!(new_demand.data_channel_uuid, demand.data_channel_uuid);
        admissions.detach(
            lease,
            demand.data_channel_uuid.as_ref().ok_or("missing channel")?,
        );
        assert_eq!(
            admissions.attach(
                peer(replacement),
                &hello(&new_demand, replacement),
                now + admissions.policy().attach_timeout
            )?,
            replacement
        );
        Ok(())
    }
}

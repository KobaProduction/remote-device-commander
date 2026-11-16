//! Transport-neutral auxiliary WSS demand and lease accounting.
//! A caller/route is authenticated by the server use case before admission;
//! transport adapters own the actual TLS connection and control messages.

use crate::routing::ConnectionLease;
use rdc_server_domain::{
    PrincipalRef,
    route::{ProxySessionUuid, ProxyStreamUuid, TransferUuid},
};
use std::{collections::BTreeMap, time::Duration};

/// Configurable monotonic time budgets and bounded consumer capacities.
#[derive(Debug, Clone, Copy)]
pub struct DataChannelPolicy {
    /// Time allowed for the outbound auxiliary mTLS attachment.
    pub attach_timeout: Duration,
    /// Maximum time between *verified* file-byte acknowledgements.
    pub file_progress_timeout: Duration,
    /// Maximum silence of a live HTTP/SSE stream.
    pub http_stream_timeout: Duration,
    /// Warm socket retention following useful HTTP traffic.
    pub proxy_warm_timeout: Duration,
    /// Time allowed to flush final acknowledgements before socket closure.
    pub close_grace: Duration,
    /// Concurrent independently-addressed file sessions.
    pub maximum_files: usize,
    /// Concurrent independently-addressed HTTP/SSE streams.
    pub maximum_http_streams: usize,
}

impl Default for DataChannelPolicy {
    fn default() -> Self {
        Self {
            attach_timeout: Duration::from_secs(15),
            file_progress_timeout: Duration::from_secs(10),
            http_stream_timeout: Duration::from_mins(5),
            proxy_warm_timeout: Duration::from_mins(5),
            close_grace: Duration::from_secs(2),
            maximum_files: 4,
            maximum_http_streams: 4,
        }
    }
}

impl DataChannelPolicy {
    /// Fail closed on zero timeouts/capacities and invalid configured budgets.
    ///
    /// # Errors
    /// Rejects a configuration that cannot safely expire work.
    pub fn validate(self) -> Result<Self, DataChannelError> {
        if self.attach_timeout.is_zero()
            || self.file_progress_timeout.is_zero()
            || self.http_stream_timeout.is_zero()
            || self.proxy_warm_timeout.is_zero()
            || self.close_grace.is_zero()
            || [
                self.attach_timeout,
                self.file_progress_timeout,
                self.http_stream_timeout,
                self.proxy_warm_timeout,
                self.close_grace,
            ]
            .iter()
            .any(|duration| duration.as_millis() > 3_600_000)
            || !(1..=4).contains(&self.maximum_files)
            || !(1..=4).contains(&self.maximum_http_streams)
        {
            return Err(DataChannelError::InvalidPolicy);
        }
        Ok(self)
    }
}

/// A file transfer or one particular request within a selected proxy route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DataConsumer {
    /// Binary transfer; not a terminal session or HTTP stream.
    File(TransferUuid),
    /// One HTTP/SSE stream; several ports share the same WSS.
    Http {
        /// Previously admitted loopback route.
        proxy: ProxySessionUuid,
        /// Particular request/response stream.
        stream: ProxyStreamUuid,
    },
}

/// Observable transport stage; route authority is independent of this state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataChannelState {
    /// No auxiliary socket or attachment attempt is needed.
    Dormant,
    /// A control-WSS demand must be delivered to the device.
    Requested,
    /// The client is establishing its outbound mTLS socket.
    Connecting,
    /// The attached socket may carry authorized data frames.
    Active,
    /// No consumers remain; final protocol acknowledgements may flush.
    Draining,
}

/// Typed effects for the transport adapter to execute outside this state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataChannelAction {
    /// One new demand for a client-initiated auxiliary WebSocket.
    Demand(u64),
    /// Close an attempt/socket only if it still matches this local attempt.
    Close(u64),
    /// Cancel a transfer that timed out, was denied, or lost its channel.
    CancelFile(TransferUuid),
    /// Cancel only the named HTTP/SSE stream.
    CancelHttp {
        /// The registered loopback route.
        proxy: ProxySessionUuid,
        /// The specific HTTP/SSE exchange.
        stream: ProxyStreamUuid,
    },
}

/// Stable application-level decisions; no transport or secret strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataChannelError {
    /// Control connection or device identity no longer matches.
    StaleControl,
    /// An old or unexpected attachment tried to mutate the channel.
    StaleAttempt,
    /// The requested transfer or stream is already present.
    DuplicateConsumer,
    /// The consumer is absent or belongs to another principal.
    NotFound,
    /// A configured per-device resource budget was exceeded.
    ResourceExhausted,
    /// The auxiliary channel still has another caller's active consumers.
    Busy,
    /// This operation requires another channel stage.
    InvalidState,
    /// Timers must be monotonic.
    InvalidTime,
    /// A configured lifecycle limit is invalid.
    InvalidPolicy,
    /// The internal sequence was exhausted, never silently wrap it.
    ExhaustedSequence,
}

#[derive(Clone)]
struct Lease {
    caller: PrincipalRef,
    last_progress: Duration,
    acknowledged_bytes: u64,
}

#[derive(Debug, Clone, Copy)]
enum Phase {
    Dormant,
    Requested { attempt: u64, since: Duration },
    Connecting { attempt: u64, since: Duration },
    Active { attempt: u64 },
    Draining { attempt: u64, since: Duration },
}

impl Phase {
    const fn state(self) -> DataChannelState {
        match self {
            Self::Dormant => DataChannelState::Dormant,
            Self::Requested { .. } => DataChannelState::Requested,
            Self::Connecting { .. } => DataChannelState::Connecting,
            Self::Active { .. } => DataChannelState::Active,
            Self::Draining { .. } => DataChannelState::Draining,
        }
    }
    const fn attempt(self) -> Option<u64> {
        match self {
            Self::Dormant => None,
            Self::Requested { attempt, .. }
            | Self::Connecting { attempt, .. }
            | Self::Active { attempt }
            | Self::Draining { attempt, .. } => Some(attempt),
        }
    }
}

/// Owns independent consumer leases for **one** authenticated device route.
/// Callers serialize mutations; the actual WSS dial, TLS peer verification,
/// principal-grant checks, nonce issuance, and I/O remain adapter/use-case work.
pub struct DataChannelLifecycle {
    route: ConnectionLease,
    control_live: bool,
    policy: DataChannelPolicy,
    phase: Phase,
    next_attempt: u64,
    last_clock: Duration,
    consumers: BTreeMap<DataConsumer, Lease>,
    last_proxy_traffic: Option<Duration>,
}

impl DataChannelLifecycle {
    /// Compose a lifecycle for the currently verified and live control route.
    ///
    /// # Errors
    /// Refuses zero budgets and a nil connection generation.
    pub fn new(
        route: ConnectionLease,
        policy: DataChannelPolicy,
    ) -> Result<Self, DataChannelError> {
        policy.validate()?;
        if route.generation == 0 {
            return Err(DataChannelError::StaleControl);
        }
        Ok(Self {
            route,
            control_live: true,
            policy,
            phase: Phase::Dormant,
            next_attempt: 0,
            last_clock: Duration::ZERO,
            consumers: BTreeMap::new(),
            last_proxy_traffic: None,
        })
    }

    /// Present physical channel state for status, not an access grant.
    #[must_use]
    pub const fn state(&self) -> DataChannelState {
        self.phase.state()
    }

    /// Active/opening transport generation for adapter completion fencing.
    #[must_use]
    pub const fn attempt(&self) -> Option<u64> {
        self.phase.attempt()
    }

    /// Number of active file/HTTP consumers, excluding dormant route metadata.
    #[must_use]
    pub fn consumers(&self) -> usize {
        self.consumers.len()
    }

    fn ensure_route(&self, route: ConnectionLease) -> Result<(), DataChannelError> {
        if !self.control_live || self.route != route || route.generation == 0 {
            return Err(DataChannelError::StaleControl);
        }
        Ok(())
    }

    fn advance(&mut self, now: Duration) -> Result<(), DataChannelError> {
        if now < self.last_clock {
            return Err(DataChannelError::InvalidTime);
        }
        self.last_clock = now;
        Ok(())
    }

    fn capacity(&self, consumer: DataConsumer) -> Result<(), DataChannelError> {
        if self.consumers.contains_key(&consumer) {
            return Err(DataChannelError::DuplicateConsumer);
        }
        let (count, maximum) = match consumer {
            DataConsumer::File(_) => (
                self.consumers
                    .keys()
                    .filter(|key| matches!(key, DataConsumer::File(_)))
                    .count(),
                self.policy.maximum_files,
            ),
            DataConsumer::Http { .. } => (
                self.consumers
                    .keys()
                    .filter(|key| matches!(key, DataConsumer::Http { .. }))
                    .count(),
                self.policy.maximum_http_streams,
            ),
        };
        if count >= maximum {
            Err(DataChannelError::ResourceExhausted)
        } else {
            Ok(())
        }
    }

    /// Admit one verified consumer and request exactly one dial if dormant.
    /// Registering a proxy route *without an HTTP request* never calls this.
    ///
    /// # Errors
    /// Rejects a stale route, duplicate ID, exhausted capacity or invalid time.
    pub fn acquire(
        &mut self,
        route: ConnectionLease,
        caller: PrincipalRef,
        consumer: DataConsumer,
        now: Duration,
    ) -> Result<Vec<DataChannelAction>, DataChannelError> {
        self.ensure_route(route)?;
        self.advance(now)?;
        self.capacity(consumer)?;
        if matches!(self.phase, Phase::Dormant) && self.next_attempt == u64::MAX {
            return Err(DataChannelError::ExhaustedSequence);
        }
        self.consumers.insert(
            consumer,
            Lease {
                caller,
                last_progress: now,
                acknowledged_bytes: 0,
            },
        );
        if matches!(consumer, DataConsumer::Http { .. }) {
            self.last_proxy_traffic = Some(now);
        }
        self.wake(now)
    }

    fn wake(&mut self, now: Duration) -> Result<Vec<DataChannelAction>, DataChannelError> {
        match self.phase {
            Phase::Dormant => {
                self.next_attempt = self
                    .next_attempt
                    .checked_add(1)
                    .ok_or(DataChannelError::ExhaustedSequence)?;
                self.phase = Phase::Requested {
                    attempt: self.next_attempt,
                    since: now,
                };
                Ok(vec![DataChannelAction::Demand(self.next_attempt)])
            }
            Phase::Draining { attempt, .. } => {
                self.phase = Phase::Active { attempt };
                Ok(Vec::new())
            }
            Phase::Requested { .. } | Phase::Connecting { .. } | Phase::Active { .. } => {
                Ok(Vec::new())
            }
        }
    }

    /// Observe the device's control-plane notification that the outbound dial began.
    /// The transport must independently authenticate and consume the demand nonce.
    ///
    /// # Errors
    /// Rejects old attachment IDs and unexpected state transitions.
    pub fn connecting(
        &mut self,
        route: ConnectionLease,
        attempt: u64,
        now: Duration,
    ) -> Result<(), DataChannelError> {
        self.ensure_route(route)?;
        self.advance(now)?;
        match self.phase {
            Phase::Requested {
                attempt: current,
                since,
            } if current == attempt && now.saturating_sub(since) < self.policy.attach_timeout => {
                self.phase = Phase::Connecting { attempt, since };
                Ok(())
            }
            _ => Err(DataChannelError::StaleAttempt),
        }
    }

    /// Mark a mTLS/nonce/route-verified auxiliary socket as attached.
    /// No data may be sent before the transport performs those checks.
    ///
    /// # Errors
    /// Rejects stale, timed-out or consumer-free attachment attempts.
    pub fn attached(
        &mut self,
        route: ConnectionLease,
        attempt: u64,
        now: Duration,
    ) -> Result<(), DataChannelError> {
        self.ensure_route(route)?;
        self.advance(now)?;
        match self.phase {
            Phase::Connecting {
                attempt: current,
                since,
            } if current == attempt
                && !self.consumers.is_empty()
                && now.saturating_sub(since) < self.policy.attach_timeout =>
            {
                self.phase = Phase::Active { attempt };
                for lease in self.consumers.values_mut() {
                    lease.last_progress = now;
                }
                Ok(())
            }
            _ => Err(DataChannelError::StaleAttempt),
        }
    }

    /// Record only a *verified, newly acknowledged* byte offset.
    /// Duplicate ACKs never extend file progress lifetime.
    ///
    /// # Errors
    /// Rejects missing transfers, backwards offsets or inactive data sockets.
    pub fn acknowledge_file(
        &mut self,
        route: ConnectionLease,
        transfer: TransferUuid,
        offset: u64,
        now: Duration,
    ) -> Result<(), DataChannelError> {
        self.ensure_route(route)?;
        self.advance(now)?;
        if !matches!(self.phase, Phase::Active { .. }) {
            return Err(DataChannelError::InvalidState);
        }
        let lease = self
            .consumers
            .get_mut(&DataConsumer::File(transfer))
            .ok_or(DataChannelError::NotFound)?;
        if offset < lease.acknowledged_bytes {
            return Err(DataChannelError::InvalidState);
        }
        if offset > lease.acknowledged_bytes {
            lease.acknowledged_bytes = offset;
            lease.last_progress = now;
        }
        Ok(())
    }

    /// Confirm meaningful HTTP/SSE application traffic on an existing stream.
    /// WSS ping/pong and control heartbeats must never invoke this.
    ///
    /// # Errors
    /// Rejects unknown streams or inactive sockets.
    pub fn observe_http(
        &mut self,
        route: ConnectionLease,
        proxy: ProxySessionUuid,
        stream: ProxyStreamUuid,
        now: Duration,
    ) -> Result<(), DataChannelError> {
        self.ensure_route(route)?;
        self.advance(now)?;
        if !matches!(self.phase, Phase::Active { .. }) {
            return Err(DataChannelError::InvalidState);
        }
        let key = DataConsumer::Http { proxy, stream };
        let lease = self
            .consumers
            .get_mut(&key)
            .ok_or(DataChannelError::NotFound)?;
        lease.last_progress = now;
        self.last_proxy_traffic = Some(now);
        Ok(())
    }

    /// Finish a caller-owned resource, leaving unrelated consumers untouched.
    ///
    /// # Errors
    /// Rejects missing or foreign-owned resources.
    pub fn release(
        &mut self,
        route: ConnectionLease,
        caller: &PrincipalRef,
        consumer: DataConsumer,
        now: Duration,
    ) -> Result<Vec<DataChannelAction>, DataChannelError> {
        self.ensure_route(route)?;
        self.advance(now)?;
        let existing = self
            .consumers
            .get(&consumer)
            .ok_or(DataChannelError::NotFound)?;
        if &existing.caller != caller {
            return Err(DataChannelError::NotFound);
        }
        self.consumers.remove(&consumer);
        Ok(self.release_if_idle(now))
    }

    /// An explicit close request can drain only a consumer-free channel.
    ///
    /// # Errors
    /// Rejects requests to evict another caller's live work.
    pub fn close_idle(
        &mut self,
        route: ConnectionLease,
        now: Duration,
    ) -> Result<Vec<DataChannelAction>, DataChannelError> {
        self.ensure_route(route)?;
        self.advance(now)?;
        if !self.consumers.is_empty() {
            return Err(DataChannelError::Busy);
        }
        self.last_proxy_traffic = None;
        Ok(self.release_if_idle(now))
    }

    fn release_if_idle(&mut self, now: Duration) -> Vec<DataChannelAction> {
        if !self.consumers.is_empty() || self.last_proxy_traffic.is_some() {
            return Vec::new();
        }
        match self.phase {
            Phase::Requested { attempt, .. } | Phase::Connecting { attempt, .. } => {
                self.phase = Phase::Dormant;
                vec![DataChannelAction::Close(attempt)]
            }
            Phase::Active { attempt } => {
                self.phase = Phase::Draining {
                    attempt,
                    since: now,
                };
                Vec::new()
            }
            Phase::Draining { .. } | Phase::Dormant => Vec::new(),
        }
    }

    /// Expire independent idle streams and the physical socket if no lease survives.
    /// Pass a monotonic clock reading; callers serialize concurrent wake/close calls.
    ///
    /// # Errors
    /// Rejects backwards time.
    pub fn tick(&mut self, now: Duration) -> Result<Vec<DataChannelAction>, DataChannelError> {
        self.advance(now)?;
        if let Phase::Requested { since, attempt } | Phase::Connecting { since, attempt } =
            self.phase
            && now.saturating_sub(since) >= self.policy.attach_timeout
        {
            let mut effects = self.cancel_all();
            self.phase = Phase::Dormant;
            effects.push(DataChannelAction::Close(attempt));
            return Ok(effects);
        }
        let mut actions = self.expire_consumers(now);
        if self
            .last_proxy_traffic
            .is_some_and(|last| now.saturating_sub(last) >= self.policy.proxy_warm_timeout)
        {
            self.last_proxy_traffic = None;
        }
        actions.extend(self.release_if_idle(now));
        if let Phase::Draining { attempt, since } = self.phase
            && now.saturating_sub(since) >= self.policy.close_grace
        {
            self.phase = Phase::Dormant;
            actions.push(DataChannelAction::Close(attempt));
        }
        Ok(actions)
    }

    fn expire_consumers(&mut self, now: Duration) -> Vec<DataChannelAction> {
        if !matches!(self.phase, Phase::Active { .. } | Phase::Draining { .. }) {
            return Vec::new();
        }
        let expired: Vec<_> = self
            .consumers
            .iter()
            .filter_map(|(key, lease)| {
                let limit = match key {
                    DataConsumer::File(_) => self.policy.file_progress_timeout,
                    DataConsumer::Http { .. } => self.policy.http_stream_timeout,
                };
                (now.saturating_sub(lease.last_progress) >= limit).then_some(*key)
            })
            .collect();
        expired
            .into_iter()
            .filter_map(|key| {
                self.consumers
                    .remove(&key)
                    .map(|_| Self::cancel_action(key))
            })
            .collect()
    }

    const fn cancel_action(key: DataConsumer) -> DataChannelAction {
        match key {
            DataConsumer::File(transfer) => DataChannelAction::CancelFile(transfer),
            DataConsumer::Http { proxy, stream } => DataChannelAction::CancelHttp { proxy, stream },
        }
    }

    fn cancel_all(&mut self) -> Vec<DataChannelAction> {
        self.last_proxy_traffic = None;
        let keys: Vec<_> = self.consumers.keys().copied().collect();
        self.consumers.clear();
        keys.into_iter().map(Self::cancel_action).collect()
    }

    /// Remove every stream belonging to one revoked external principal.
    /// A different caller's active work is never cancelled by this operation.
    ///
    /// # Errors
    /// Rejects a monotonic clock regression.
    pub fn revoke_caller(
        &mut self,
        caller: &PrincipalRef,
        now: Duration,
    ) -> Result<Vec<DataChannelAction>, DataChannelError> {
        self.advance(now)?;
        let expired: Vec<_> = self
            .consumers
            .iter()
            .filter_map(|(key, lease)| (&lease.caller == caller).then_some(*key))
            .collect();
        let mut actions = Vec::new();
        for key in expired {
            self.consumers.remove(&key);
            actions.push(Self::cancel_action(key));
        }
        if !self
            .consumers
            .keys()
            .any(|key| matches!(key, DataConsumer::Http { .. }))
        {
            self.last_proxy_traffic = None;
        }
        actions.extend(self.release_if_idle(now));
        Ok(actions)
    }

    /// Fail closed on loss or revocation of the authenticated control WebSocket.
    /// All outstanding data operations become invalid; no new demand can open
    /// until a separately verified control replacement is installed.
    ///
    /// # Errors
    /// Rejects an event from a stale or different control route.
    pub fn control_lost(
        &mut self,
        route: ConnectionLease,
        now: Duration,
    ) -> Result<Vec<DataChannelAction>, DataChannelError> {
        self.ensure_route(route)?;
        self.advance(now)?;
        let mut actions = self.cancel_all();
        if let Some(attempt) = self.phase.attempt() {
            actions.push(DataChannelAction::Close(attempt));
        }
        self.control_live = false;
        self.phase = Phase::Dormant;
        Ok(actions)
    }

    /// Atomically invalidate all data leases after a verified control replacement.
    /// The caller must have independently authenticated the new control route.
    ///
    /// # Errors
    /// Rejects a route for another device or a zero/new-old generation.
    pub fn replace_control(
        &mut self,
        next: ConnectionLease,
        now: Duration,
    ) -> Result<Vec<DataChannelAction>, DataChannelError> {
        self.advance(now)?;
        if next.device_uuid != self.route.device_uuid
            || next.generation == 0
            || next == self.route
            || (next.server_epoch_uuid == self.route.server_epoch_uuid
                && next.generation <= self.route.generation)
        {
            return Err(DataChannelError::StaleControl);
        }
        let mut actions = self.cancel_all();
        if let Some(attempt) = self.phase.attempt() {
            actions.push(DataChannelAction::Close(attempt));
        }
        self.route = next;
        self.control_live = true;
        self.phase = Phase::Dormant;
        Ok(actions)
    }

    /// A failed data-only connection must not disturb the control route.
    /// Unsafe HTTP methods and uncertain file publications are not retried here.
    ///
    /// # Errors
    /// Rejects a stale or unrelated channel completion.
    pub fn auxiliary_lost(
        &mut self,
        route: ConnectionLease,
        attempt: u64,
        now: Duration,
    ) -> Result<Vec<DataChannelAction>, DataChannelError> {
        self.ensure_route(route)?;
        self.advance(now)?;
        if self.phase.attempt() != Some(attempt) {
            return Err(DataChannelError::StaleAttempt);
        }
        let mut actions = self.cancel_all();
        self.phase = Phase::Dormant;
        actions.push(DataChannelAction::Close(attempt));
        Ok(actions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rdc_server_domain::{
        DeviceUuid,
        route::{ConnectionUuid, DeviceBootUuid, ServerEpochUuid},
    };
    use uuid::Uuid;

    trait Checked<T> {
        fn checked(self) -> T;
    }

    impl<T, E: std::fmt::Debug> Checked<T> for Result<T, E> {
        fn checked(self) -> T {
            match self {
                Ok(value) => value,
                Err(error) => panic!("invalid test fixture or unexpected failure: {error:?}"),
            }
        }
    }

    fn time(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    fn route(generation: u64) -> ConnectionLease {
        ConnectionLease {
            device_uuid: DeviceUuid::new(Uuid::from_u128(1)).checked(),
            boot_uuid: DeviceBootUuid::new(Uuid::from_u128(2)).checked(),
            connection_uuid: ConnectionUuid::new(Uuid::from_u128(3)).checked(),
            server_epoch_uuid: ServerEpochUuid::new(Uuid::from_u128(4)).checked(),
            generation,
        }
    }

    fn caller(name: &str) -> PrincipalRef {
        PrincipalRef::new("test-issuer".into(), name.into()).checked()
    }

    fn file(value: u128) -> TransferUuid {
        TransferUuid::new(Uuid::from_u128(value)).checked()
    }

    fn proxy(value: u128) -> ProxySessionUuid {
        ProxySessionUuid::new(Uuid::from_u128(value)).checked()
    }

    fn stream(value: u128) -> ProxyStreamUuid {
        ProxyStreamUuid::new(Uuid::from_u128(value)).checked()
    }

    fn coordinator() -> DataChannelLifecycle {
        DataChannelLifecycle::new(route(1), DataChannelPolicy::default()).checked()
    }

    fn active_file(channel: &mut DataChannelLifecycle, transfer: TransferUuid) {
        assert_eq!(
            channel.acquire(
                route(1),
                caller("alice"),
                DataConsumer::File(transfer),
                time(0)
            ),
            Ok(vec![DataChannelAction::Demand(1)])
        );
        channel.connecting(route(1), 1, time(0)).checked();
        channel.attached(route(1), 1, time(1)).checked();
    }

    #[test]
    fn no_demand_does_not_create_an_auxiliary_connection() {
        let mut channel = coordinator();
        assert_eq!(channel.state(), DataChannelState::Dormant);
        assert_eq!(channel.attempt(), None);
        assert!(channel.tick(time(400)).checked().is_empty());
        assert_eq!(channel.state(), DataChannelState::Dormant);
    }

    #[test]
    fn one_file_opens_one_socket_and_closes_after_bounded_grace() {
        let mut channel = coordinator();
        let transfer = file(11);
        active_file(&mut channel, transfer);
        assert_eq!(channel.state(), DataChannelState::Active);
        assert!(
            channel
                .acknowledge_file(route(1), transfer, 1024, time(2))
                .is_ok()
        );
        assert!(
            channel
                .release(
                    route(1),
                    &caller("alice"),
                    DataConsumer::File(transfer),
                    time(2)
                )
                .checked()
                .is_empty()
        );
        assert_eq!(channel.state(), DataChannelState::Draining);
        assert!(channel.tick(time(3)).checked().is_empty());
        assert_eq!(channel.tick(time(4)), Ok(vec![DataChannelAction::Close(1)]));
        assert_eq!(channel.state(), DataChannelState::Dormant);
    }

    #[test]
    fn concurrent_transfers_share_one_opening_attempt() {
        let mut channel = coordinator();
        assert_eq!(
            channel.acquire(
                route(1),
                caller("alice"),
                DataConsumer::File(file(11)),
                time(0)
            ),
            Ok(vec![DataChannelAction::Demand(1)])
        );
        assert_eq!(
            channel.acquire(
                route(1),
                caller("bob"),
                DataConsumer::File(file(12)),
                time(0)
            ),
            Ok(vec![])
        );
        assert_eq!(channel.consumers(), 2);
        channel.connecting(route(1), 1, time(1)).checked();
        channel.attached(route(1), 1, time(2)).checked();
        assert!(
            channel
                .release(
                    route(1),
                    &caller("alice"),
                    DataConsumer::File(file(11)),
                    time(3),
                )
                .checked()
                .is_empty()
        );
        assert_eq!(channel.state(), DataChannelState::Active);
        assert_eq!(channel.consumers(), 1);
        assert!(
            channel
                .release(
                    route(1),
                    &caller("bob"),
                    DataConsumer::File(file(12)),
                    time(3),
                )
                .checked()
                .is_empty()
        );
        assert_eq!(channel.state(), DataChannelState::Draining);
    }

    #[test]
    fn file_stall_only_expires_that_transfer_and_duplicate_ack_is_not_progress() {
        let mut channel = coordinator();
        active_file(&mut channel, file(11));
        channel
            .acknowledge_file(route(1), file(11), 123, time(3))
            .checked();
        channel
            .acknowledge_file(route(1), file(11), 123, time(11))
            .checked();
        assert!(channel.tick(time(12)).checked().is_empty());
        assert_eq!(
            channel.tick(time(13)),
            Ok(vec![DataChannelAction::CancelFile(file(11))])
        );
        assert_eq!(channel.state(), DataChannelState::Draining);
        assert_eq!(
            channel.tick(time(15)),
            Ok(vec![DataChannelAction::Close(1)])
        );
    }

    #[test]
    fn proxy_route_does_not_dial_until_first_real_request_and_warms_for_five_minutes() {
        let mut channel = coordinator();
        assert_eq!(channel.state(), DataChannelState::Dormant);
        let key = DataConsumer::Http {
            proxy: proxy(21),
            stream: stream(31),
        };
        assert_eq!(
            channel.acquire(route(1), caller("alice"), key, time(0)),
            Ok(vec![DataChannelAction::Demand(1)])
        );
        channel.connecting(route(1), 1, time(1)).checked();
        channel.attached(route(1), 1, time(1)).checked();
        channel
            .observe_http(route(1), proxy(21), stream(31), time(4))
            .checked();
        assert!(
            channel
                .release(route(1), &caller("alice"), key, time(4))
                .checked()
                .is_empty()
        );
        assert_eq!(channel.state(), DataChannelState::Active);
        assert!(channel.tick(time(303)).checked().is_empty());
        assert_eq!(channel.state(), DataChannelState::Active);
        assert!(channel.tick(time(304)).checked().is_empty());
        assert_eq!(channel.state(), DataChannelState::Draining);
        assert_eq!(
            channel.tick(time(306)),
            Ok(vec![DataChannelAction::Close(1)])
        );
    }

    #[test]
    fn file_completion_never_closes_an_active_proxy_stream() {
        let mut channel = coordinator();
        active_file(&mut channel, file(11));
        let http = DataConsumer::Http {
            proxy: proxy(21),
            stream: stream(31),
        };
        assert!(
            channel
                .acquire(route(1), caller("bob"), http, time(2))
                .checked()
                .is_empty()
        );
        assert!(
            channel
                .release(
                    route(1),
                    &caller("alice"),
                    DataConsumer::File(file(11)),
                    time(3),
                )
                .checked()
                .is_empty()
        );
        assert_eq!(channel.state(), DataChannelState::Active);
        assert_eq!(channel.consumers(), 1);
        assert_eq!(
            channel.close_idle(route(1), time(4)),
            Err(DataChannelError::Busy)
        );
        assert!(
            channel
                .release(route(1), &caller("bob"), http, time(4))
                .checked()
                .is_empty()
        );
        assert_eq!(channel.state(), DataChannelState::Active);
    }

    #[test]
    fn proxy_orphan_is_cancelled_without_resetting_other_file_deadlines() {
        let mut channel = coordinator();
        let http = DataConsumer::Http {
            proxy: proxy(21),
            stream: stream(31),
        };
        assert_eq!(
            channel.acquire(route(1), caller("bob"), http, time(0)),
            Ok(vec![DataChannelAction::Demand(1)])
        );
        channel.connecting(route(1), 1, time(0)).checked();
        channel.attached(route(1), 1, time(0)).checked();
        assert_eq!(
            channel.tick(time(300)),
            Ok(vec![DataChannelAction::CancelHttp {
                proxy: proxy(21),
                stream: stream(31),
            }])
        );
        assert_eq!(channel.state(), DataChannelState::Draining);
    }

    #[test]
    fn cancel_during_dial_does_not_leave_a_ghost_connection() {
        let mut channel = coordinator();
        assert_eq!(
            channel.acquire(
                route(1),
                caller("alice"),
                DataConsumer::File(file(11)),
                time(0)
            ),
            Ok(vec![DataChannelAction::Demand(1)])
        );
        assert_eq!(
            channel.release(
                route(1),
                &caller("alice"),
                DataConsumer::File(file(11)),
                time(1)
            ),
            Ok(vec![DataChannelAction::Close(1)])
        );
        assert_eq!(channel.state(), DataChannelState::Dormant);
        assert_eq!(
            channel.connecting(route(1), 1, time(2)),
            Err(DataChannelError::StaleAttempt)
        );
    }

    #[test]
    fn a_new_request_cancels_draining_without_reusing_a_stale_timer() {
        let mut channel = coordinator();
        active_file(&mut channel, file(11));
        channel
            .release(
                route(1),
                &caller("alice"),
                DataConsumer::File(file(11)),
                time(2),
            )
            .checked();
        assert_eq!(channel.state(), DataChannelState::Draining);
        assert!(
            channel
                .acquire(
                    route(1),
                    caller("bob"),
                    DataConsumer::File(file(12)),
                    time(3)
                )
                .checked()
                .is_empty()
        );
        assert_eq!(channel.state(), DataChannelState::Active);
        assert!(channel.tick(time(4)).checked().is_empty());
        assert_eq!(channel.attempt(), Some(1));
    }

    #[test]
    fn lost_control_revokes_all_data_work_until_a_verified_replacement() {
        let mut channel = coordinator();
        active_file(&mut channel, file(11));
        assert_eq!(
            channel.control_lost(route(1), time(2)),
            Ok(vec![
                DataChannelAction::CancelFile(file(11)),
                DataChannelAction::Close(1)
            ])
        );
        assert_eq!(channel.state(), DataChannelState::Dormant);
        assert_eq!(
            channel.acquire(
                route(1),
                caller("alice"),
                DataConsumer::File(file(12)),
                time(3)
            ),
            Err(DataChannelError::StaleControl)
        );
        assert_eq!(channel.replace_control(route(2), time(4)), Ok(vec![]));
        assert_eq!(
            channel.acquire(
                route(2),
                caller("alice"),
                DataConsumer::File(file(12)),
                time(4)
            ),
            Ok(vec![DataChannelAction::Demand(2)])
        );
    }

    #[test]
    fn a_stalled_file_does_not_interrupt_a_concurrent_http_stream() {
        let mut channel = coordinator();
        active_file(&mut channel, file(11));
        let http = DataConsumer::Http {
            proxy: proxy(21),
            stream: stream(31),
        };
        channel
            .acquire(route(1), caller("bob"), http, time(2))
            .checked();
        assert_eq!(
            channel.tick(time(11)),
            Ok(vec![DataChannelAction::CancelFile(file(11))])
        );
        assert_eq!(channel.state(), DataChannelState::Active);
        assert_eq!(channel.consumers(), 1);
    }

    #[test]
    fn policy_rejects_unbounded_or_disabled_capacity() {
        let invalid = DataChannelPolicy {
            maximum_files: 5,
            ..DataChannelPolicy::default()
        };
        assert!(matches!(
            DataChannelLifecycle::new(route(1), invalid),
            Err(DataChannelError::InvalidPolicy)
        ));
        let disabled = DataChannelPolicy {
            maximum_http_streams: 0,
            ..DataChannelPolicy::default()
        };
        assert!(matches!(
            DataChannelLifecycle::new(route(1), disabled),
            Err(DataChannelError::InvalidPolicy)
        ));
    }

    #[test]
    fn old_control_route_never_reuses_the_data_socket() {
        let mut channel = coordinator();
        active_file(&mut channel, file(11));
        let effects = channel.replace_control(route(2), time(2)).checked();
        assert_eq!(
            effects,
            vec![
                DataChannelAction::CancelFile(file(11)),
                DataChannelAction::Close(1)
            ]
        );
        assert_eq!(channel.state(), DataChannelState::Dormant);
        assert_eq!(
            channel.acquire(
                route(1),
                caller("alice"),
                DataConsumer::File(file(12)),
                time(3)
            ),
            Err(DataChannelError::StaleControl)
        );
        assert_eq!(
            channel.acquire(
                route(2),
                caller("alice"),
                DataConsumer::File(file(12)),
                time(3)
            ),
            Ok(vec![DataChannelAction::Demand(2)])
        );
        assert_eq!(
            channel.attached(route(2), 1, time(4)),
            Err(DataChannelError::StaleAttempt)
        );
    }

    #[test]
    fn revoke_one_principal_preserves_other_principals_work() {
        let mut channel = coordinator();
        active_file(&mut channel, file(11));
        assert!(
            channel
                .acquire(
                    route(1),
                    caller("bob"),
                    DataConsumer::File(file(12)),
                    time(2)
                )
                .checked()
                .is_empty()
        );
        assert_eq!(
            channel.revoke_caller(&caller("alice"), time(3)),
            Ok(vec![DataChannelAction::CancelFile(file(11))])
        );
        assert_eq!(channel.state(), DataChannelState::Active);
        assert_eq!(channel.consumers(), 1);
        assert_eq!(
            channel.release(
                route(1),
                &caller("alice"),
                DataConsumer::File(file(12)),
                time(3)
            ),
            Err(DataChannelError::NotFound)
        );
    }

    #[test]
    fn attach_timeout_fails_pending_work_without_replaying_it() {
        let mut channel = coordinator();
        assert_eq!(
            channel.acquire(
                route(1),
                caller("alice"),
                DataConsumer::File(file(11)),
                time(0)
            ),
            Ok(vec![DataChannelAction::Demand(1)])
        );
        assert_eq!(
            channel.tick(time(15)),
            Ok(vec![
                DataChannelAction::CancelFile(file(11)),
                DataChannelAction::Close(1)
            ])
        );
        assert_eq!(channel.state(), DataChannelState::Dormant);
        assert_eq!(channel.consumers(), 0);
    }

    #[test]
    fn capacity_and_clock_bounds_fail_closed_without_extra_dial() {
        let policy = DataChannelPolicy {
            maximum_files: 1,
            ..DataChannelPolicy::default()
        };
        let mut channel = DataChannelLifecycle::new(route(1), policy).checked();
        assert_eq!(
            channel.acquire(
                route(1),
                caller("alice"),
                DataConsumer::File(file(11)),
                time(0)
            ),
            Ok(vec![DataChannelAction::Demand(1)])
        );
        assert_eq!(
            channel.acquire(
                route(1),
                caller("bob"),
                DataConsumer::File(file(12)),
                time(1)
            ),
            Err(DataChannelError::ResourceExhausted)
        );
        assert_eq!(
            channel.tick(Duration::ZERO),
            Err(DataChannelError::InvalidTime)
        );
        assert_eq!(channel.consumers(), 1);
        assert_eq!(channel.attempt(), Some(1));
    }
}

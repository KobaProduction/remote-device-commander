//! Authenticated connection lifecycle; adapters own framing and TLS.
use crate::{Capabilities, DeviceRegistry, PortFuture, UseCaseError};
use rdc_server_domain::{
    DeviceUuid, EnrollmentStatus, KeyFingerprint,
    route::{ConnectionUuid, DeviceBootUuid, ServerEpochUuid},
};
use std::sync::Arc;

/// Server-assigned complete route authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionLease {
    /// Authenticated stable device.
    pub device_uuid: DeviceUuid,
    /// Client process incarnation.
    pub boot_uuid: DeviceBootUuid,
    /// Server-generated connection.
    pub connection_uuid: ConnectionUuid,
    /// Fresh server process epoch.
    pub server_epoch_uuid: ServerEpochUuid,
    /// Serialized per-device generation, never client selected.
    pub generation: u64,
}
/// Credential facts verified by TLS and the device identity adapter.
#[derive(Debug, Clone, Copy)]
pub struct VerifiedDevice {
    /// UUID SAN bound to the proved key.
    pub device_uuid: DeviceUuid,
    /// Verified public-key digest.
    pub key: KeyFingerprint,
    /// Certificate expiry; checked throughout a long-lived channel.
    pub expires_unix_ms: u64,
}
/// Client capability offer, never enabled by the server.
#[derive(Debug, Clone, Copy)]
pub struct ConnectionOffer {
    /// Actual client process incarnation.
    pub boot_uuid: DeviceBootUuid,
    /// Actual startup-enabled capability offer.
    pub capabilities: Capabilities,
}
/// Protocol-independent connection rejection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoutingError {
    /// Registry/credential is not currently approved.
    Unauthenticated,
    /// Old connection or epoch has no authority.
    StaleConnection,
    /// Infrastructure failed.
    Unavailable,
}
impl From<UseCaseError> for RoutingError {
    fn from(_: UseCaseError) -> Self {
        Self::Unavailable
    }
}
/// Application-owned time source.
pub trait Clock: Send + Sync {
    /// Current UTC Unix milliseconds for credential expiry.
    fn unix_ms(&self) -> u64;
    /// Monotonic process-local milliseconds for liveness deadlines.
    fn monotonic_ms(&self) -> u64;
}
/// Atomic active-connection persistence, distinct from terminal ownership.
pub trait ConnectionStore: Send + Sync {
    /// Replaces a route and allocates server-owned connection/generation/epoch.
    fn accept(
        &self,
        device: VerifiedDevice,
        registration_revision: u64,
        offer: ConnectionOffer,
        now_ms: u64,
        monotonic_ms: u64,
    ) -> PortFuture<'_, ConnectionLease>;
    /// Updates only this complete current fence.
    fn heartbeat(
        &self,
        lease: ConnectionLease,
        now_ms: u64,
        monotonic_ms: u64,
    ) -> PortFuture<'_, bool>;
    /// A late disconnect cannot remove a replacement.
    fn close_if_current(&self, lease: ConnectionLease) -> PortFuture<'_, bool>;
}
/// Shared handshake/heartbeat logic for gRPC and binary WSS.
pub struct ConnectionLifecycle {
    registry: Arc<dyn DeviceRegistry>,
    connections: Arc<dyn ConnectionStore>,
    clock: Arc<dyn Clock>,
}
impl ConnectionLifecycle {
    /// Composes credential-independent registry and runtime ports.
    #[must_use]
    pub fn new(
        registry: Arc<dyn DeviceRegistry>,
        connections: Arc<dyn ConnectionStore>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            registry,
            connections,
            clock,
        }
    }
    /// Establishes an approved key-bound connection, independent of caller grants.
    ///
    /// # Errors
    /// Rejects expired, unknown, pending, revoked or changed-key credentials.
    pub async fn connect(
        &self,
        device: VerifiedDevice,
        offer: ConnectionOffer,
    ) -> Result<ConnectionLease, RoutingError> {
        let now = self.clock.unix_ms();
        let (registration_revision, temporary) = self.verify(device, now).await?;
        if temporary
            && !self
                .registry
                .claim_temporary(device.device_uuid, now)
                .await?
        {
            return Err(RoutingError::Unauthenticated);
        }
        let result = self
            .connections
            .accept(
                device,
                registration_revision,
                offer,
                now,
                self.clock.monotonic_ms(),
            )
            .await;
        if temporary && result.is_err() {
            self.registry.retire_temporary(device.device_uuid).await?;
        }
        result.map_err(Into::into)
    }
    /// Revalidates an ongoing credential without inventing a client heartbeat.
    ///
    /// # Errors
    /// Rejects expired, revoked, pending or changed-key credentials.
    pub async fn revalidate(&self, device: VerifiedDevice) -> Result<(), RoutingError> {
        self.verify(device, self.clock.unix_ms()).await.map(|_| ())
    }
    /// Revalidates approval/key/expiry before refreshing the current route.
    ///
    /// # Errors
    /// Rejects expired/revoked identities and stale complete fences.
    pub async fn heartbeat(
        &self,
        device: VerifiedDevice,
        lease: ConnectionLease,
    ) -> Result<(), RoutingError> {
        if device.device_uuid != lease.device_uuid {
            return Err(RoutingError::Unauthenticated);
        }
        let now = self.clock.unix_ms();
        let (_, temporary) = self.verify(device, now).await?;
        if !self
            .connections
            .heartbeat(lease, now, self.clock.monotonic_ms())
            .await?
        {
            return Err(RoutingError::StaleConnection);
        }
        if temporary
            && !self
                .registry
                .renew_temporary(device.device_uuid, now)
                .await?
        {
            return Err(RoutingError::Unauthenticated);
        }
        Ok(())
    }
    /// Removes only a matching current route.
    ///
    /// # Errors
    /// Returns infrastructure failure.
    pub async fn disconnect(&self, lease: ConnectionLease) -> Result<(), RoutingError> {
        let closed = self.connections.close_if_current(lease).await;
        // A temporary identity can never acquire a replacement route. Retire
        // even if the route was already closed by a liveness/revocation check.
        let retired = self.registry.retire_temporary(lease.device_uuid).await;
        closed?;
        retired?;
        Ok(())
    }
    async fn verify(
        &self,
        device: VerifiedDevice,
        now_ms: u64,
    ) -> Result<(u64, bool), RoutingError> {
        if now_ms >= device.expires_unix_ms {
            return Err(RoutingError::Unauthenticated);
        }
        let record = self
            .registry
            .get(device.device_uuid)
            .await?
            .ok_or(RoutingError::Unauthenticated)?;
        if record.registration.status() != EnrollmentStatus::Approved
            || record.registration.key() != device.key
        {
            return Err(RoutingError::Unauthenticated);
        }
        Ok((
            record.registration.revision(),
            record.registration.is_temporary(),
        ))
    }
}

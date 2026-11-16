//! Registry lifecycle commands with explicit persistence and route invalidation ports.
use crate::{DeviceRegistry, OperatingSystem, PortFuture, RegisteredDevice, UseCaseError};
use rdc_server_domain::{DeviceRegistration, DeviceUuid, KeyFingerprint, PrincipalRef};
use std::sync::Arc;

/// An identity whose administrative authority was verified at the entry boundary.
pub struct Administrator(PrincipalRef);
impl Administrator {
    /// Wraps the locally authenticated operator or an independently authorized caller.
    #[must_use]
    pub const fn verified(principal: PrincipalRef) -> Self {
        Self(principal)
    }
    /// Returns the verified issuer-scoped actor.
    #[must_use]
    pub const fn principal(&self) -> &PrincipalRef {
        &self.0
    }
}
/// Verified public enrollment information; private material never crosses this port.
pub struct Enrollment {
    /// Client-generated stable device identity.
    pub device_uuid: DeviceUuid,
    /// Descriptive label.
    pub label: String,
    /// Verified SPKI digest.
    pub key: KeyFingerprint,
    /// Verified signed CSR digest.
    pub csr_sha256: [u8; 32],
    /// Descriptive OS.
    pub os: OperatingSystem,
    /// Descriptive architecture.
    pub architecture: String,
}
/// Registry command failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistryError {
    /// Invalid metadata or transition.
    Invalid,
    /// Existing identity/key/revision conflicts.
    Conflict,
    /// No matching enrollment.
    NotFound,
    /// Persistent state or route invalidation unavailable.
    Unavailable,
}
impl From<UseCaseError> for RegistryError {
    fn from(_: UseCaseError) -> Self {
        Self::Unavailable
    }
}
/// Atomic registry persistence; mutations include a bounded audit event.
pub trait RegistryStore: DeviceRegistry {
    /// Inserts a pending enrollment iff its UUID is unused.
    fn insert_pending<'a>(
        &'a self,
        record: &'a RegisteredDevice,
        csr_sha256: [u8; 32],
    ) -> PortFuture<'a, bool>;
    /// Loads the digest approved by the operator.
    fn csr_digest(&self, device_uuid: DeviceUuid) -> PortFuture<'_, Option<[u8; 32]>>;
    /// Persists a lifecycle transition only at the expected revision.
    fn compare_and_swap<'a>(
        &'a self,
        record: &'a RegisteredDevice,
        expected_revision: u64,
        actor: &'a PrincipalRef,
    ) -> PortFuture<'a, bool>;
    /// Atomically writes current device access and its audit event.
    fn set_grant<'a>(
        &'a self,
        actor: &'a PrincipalRef,
        principal: &'a PrincipalRef,
        device_uuid: DeviceUuid,
        active: bool,
    ) -> PortFuture<'a, ()>;
}
/// Revocation must invalidate the current route and dependent streams.
pub trait RouteRevoker: Send + Sync {
    /// Invalidates live routing after the persisted revoke decision.
    fn revoke(&self, device_uuid: DeviceUuid) -> PortFuture<'_, ()>;
}
/// Registry commands, shared by CLI, enrollment and management adapters.
pub struct RegistryCommands {
    store: Arc<dyn RegistryStore>,
    routes: Arc<dyn RouteRevoker>,
}
impl RegistryCommands {
    /// Composes typed persistence and connection invalidation.
    #[must_use]
    pub fn new(store: Arc<dyn RegistryStore>, routes: Arc<dyn RouteRevoker>) -> Self {
        Self { store, routes }
    }
    /// Records proved public identity as pending, never approved.
    ///
    /// # Errors
    /// Rejects invalid metadata, duplicate UUID or unavailable persistence.
    pub async fn enroll(&self, input: Enrollment) -> Result<(), RegistryError> {
        if input.architecture.is_empty()
            || input.architecture.len() > 128
            || input.architecture.chars().any(char::is_control)
        {
            return Err(RegistryError::Invalid);
        }
        let registration = DeviceRegistration::pending(input.device_uuid, input.label, input.key)
            .map_err(|_| RegistryError::Invalid)?;
        let record = RegisteredDevice {
            registration,
            os: input.os,
            architecture: input.architecture,
        };
        if !self.store.insert_pending(&record, input.csr_sha256).await? {
            return Err(RegistryError::Conflict);
        }
        Ok(())
    }
    /// Approves the same recorded CSR and proved public key.
    ///
    /// # Errors
    /// Rejects digest/key changes, duplicate decisions and revision races.
    pub async fn approve(
        &self,
        actor: &Administrator,
        device_uuid: DeviceUuid,
        csr_sha256: [u8; 32],
        key: KeyFingerprint,
    ) -> Result<(), RegistryError> {
        let mut record = self
            .store
            .get(device_uuid)
            .await?
            .ok_or(RegistryError::NotFound)?;
        if self.store.csr_digest(device_uuid).await? != Some(csr_sha256) {
            return Err(RegistryError::Conflict);
        }
        let revision = record.registration.revision();
        record
            .registration
            .approve(key)
            .map_err(|_| RegistryError::Conflict)?;
        self.save(&record, revision, actor).await
    }
    /// Revokes registry authority before invalidating its active route.
    ///
    /// # Errors
    /// Rejects invalid state, revision races and unavailable infrastructure.
    pub async fn revoke(
        &self,
        actor: &Administrator,
        device_uuid: DeviceUuid,
    ) -> Result<(), RegistryError> {
        let mut record = self
            .store
            .get(device_uuid)
            .await?
            .ok_or(RegistryError::NotFound)?;
        let revision = record.registration.revision();
        record
            .registration
            .revoke()
            .map_err(|_| RegistryError::Conflict)?;
        self.save(&record, revision, actor).await?;
        self.routes.revoke(device_uuid).await?;
        Ok(())
    }
    /// Grants or revokes ordinary device access with no proxy-specific permission.
    ///
    /// # Errors
    /// Returns not-found or persistence failures.
    pub async fn grant(
        &self,
        actor: &Administrator,
        principal: &PrincipalRef,
        device_uuid: DeviceUuid,
        active: bool,
    ) -> Result<(), RegistryError> {
        self.store
            .get(device_uuid)
            .await?
            .ok_or(RegistryError::NotFound)?;
        self.store
            .set_grant(actor.principal(), principal, device_uuid, active)
            .await?;
        Ok(())
    }
    async fn save(
        &self,
        record: &RegisteredDevice,
        revision: u64,
        actor: &Administrator,
    ) -> Result<(), RegistryError> {
        if !self
            .store
            .compare_and_swap(record, revision, actor.principal())
            .await?
        {
            return Err(RegistryError::Conflict);
        }
        Ok(())
    }
}

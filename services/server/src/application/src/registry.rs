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
    /// True only for a new one-session browser pairing.
    pub temporary: bool,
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
    /// Atomically inserts an approved identity, its initial owner grant and audit events.
    /// Returns false when the UUID is already registered, without modifying that identity.
    fn insert_paired<'a>(
        &'a self,
        record: &'a RegisteredDevice,
        csr_sha256: [u8; 32],
        principal: &'a PrincipalRef,
    ) -> PortFuture<'a, bool>;
    /// Bind an explicitly released device to any confirmed account using the same approved key.
    /// The transaction must enforce zero active grants and consume the release marker.
    fn restore_unlinked<'a>(
        &'a self,
        device_uuid: DeviceUuid,
        key: KeyFingerprint,
        principal: &'a PrincipalRef,
    ) -> PortFuture<'a, bool>;
    /// Check whether an approved permanent device is released for explicit pairing.
    fn relink_available(&self, device_uuid: DeviceUuid) -> PortFuture<'_, bool>;
    /// Loads the digest approved by the operator.
    fn csr_digest(&self, device_uuid: DeviceUuid) -> PortFuture<'_, Option<[u8; 32]>>;
    /// Persists a lifecycle transition only at the expected revision.
    fn compare_and_swap<'a>(
        &'a self,
        record: &'a RegisteredDevice,
        expected_revision: u64,
        actor: &'a PrincipalRef,
    ) -> PortFuture<'a, bool>;
    /// Atomically revokes only the caller's existing active grant, with audit.
    /// Returns false for absent/inaccessible devices or already removed access.
    fn unlink_grant<'a>(
        &'a self,
        principal: &'a PrincipalRef,
        device_uuid: DeviceUuid,
    ) -> PortFuture<'a, bool>;
    /// Atomically unlinks the caller's active grants (up to 1000), with audit.
    /// Rejects larger sets without changes; empty sets succeed.
    fn unlink_all_grants<'a>(&'a self, principal: &'a PrincipalRef) -> PortFuture<'a, ()>;
    /// Atomically writes current device access and its audit event; false on conflicting active grant.
    fn set_grant<'a>(
        &'a self,
        actor: &'a PrincipalRef,
        principal: &'a PrincipalRef,
        device_uuid: DeviceUuid,
        active: bool,
    ) -> PortFuture<'a, bool>;
}
fn pending_record(input: Enrollment) -> Result<(RegisteredDevice, [u8; 32]), RegistryError> {
    if input.architecture.is_empty()
        || input.architecture.len() > 128
        || input.architecture.chars().any(char::is_control)
    {
        return Err(RegistryError::Invalid);
    }
    let registration = if input.temporary {
        DeviceRegistration::pending_temporary(input.device_uuid, input.label, input.key)
    } else {
        DeviceRegistration::pending(input.device_uuid, input.label, input.key)
    }
    .map_err(|_| RegistryError::Invalid)?;
    Ok((
        RegisteredDevice {
            registration,
            os: input.os,
            architecture: input.architecture,
        },
        input.csr_sha256,
    ))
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
        if input.temporary {
            return Err(RegistryError::Invalid);
        }
        let (record, csr_sha256) = pending_record(input)?;
        if !self.store.insert_pending(&record, csr_sha256).await? {
            return Err(RegistryError::Conflict);
        }
        Ok(())
    }
    /// Persist a locally accepted, browser-authenticated pairing.
    ///
    /// # Errors
    /// Rejects unavailable persistence or conflicting device identity.
    pub async fn complete_pairing(
        &self,
        confirmed: crate::pairing::ConfirmedPairing,
    ) -> Result<(), RegistryError> {
        let (enrollment, principal) = confirmed.into_parts();
        let (mut record, csr_sha256) = pending_record(enrollment)?;
        let key = record.registration.key();
        record
            .registration
            .approve(key)
            .map_err(|_| RegistryError::Conflict)?;
        if !self
            .store
            .insert_paired(&record, csr_sha256, &principal)
            .await?
        {
            return Err(RegistryError::Conflict);
        }
        Ok(())
    }

    /// Check if the existing device has been released for a fresh pairing.
    ///
    /// # Errors
    /// Reports unavailable persistence.
    pub async fn relink_available(&self, device_uuid: DeviceUuid) -> Result<bool, RegistryError> {
        Ok(self.store.relink_available(device_uuid).await?)
    }

    /// Completes an explicit browser-confirmed pairing of a released device.
    ///
    /// # Errors
    /// Rejects different keys, occupied devices and administrative revocations.
    pub async fn complete_relink(
        &self,
        confirmed: crate::pairing::ConfirmedPairing,
    ) -> Result<(), RegistryError> {
        let (enrollment, principal) = confirmed.into_parts();
        if enrollment.temporary {
            return Err(RegistryError::Invalid);
        }
        if self
            .store
            .restore_unlinked(enrollment.device_uuid, enrollment.key, &principal)
            .await?
        {
            Ok(())
        } else {
            Err(RegistryError::Conflict)
        }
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
    /// Removes the authenticated caller's access and releases the device for fresh pairing.
    ///
    /// # Errors
    /// Masks absent and inaccessible grants and reports persistence failures.
    pub async fn unlink(
        &self,
        principal: &PrincipalRef,
        device_uuid: DeviceUuid,
    ) -> Result<(), RegistryError> {
        if self.store.unlink_grant(principal, device_uuid).await? {
            Ok(())
        } else {
            Err(RegistryError::NotFound)
        }
    }

    /// Removes all active grants of this account, without changing device registrations.
    ///
    /// # Errors
    /// Rejects oversized sets atomically and reports persistence failures.
    pub async fn unlink_all(&self, principal: &PrincipalRef) -> Result<(), RegistryError> {
        self.store
            .unlink_all_grants(principal)
            .await
            .map_err(|error| {
                if error == UseCaseError::InvalidInput {
                    RegistryError::Invalid
                } else {
                    RegistryError::Unavailable
                }
            })
    }

    /// Retire only the persistent identity that proved possession for removal.
    /// A repeated acknowledgement is safe after a lost response.
    ///
    /// # Errors
    /// Rejects key mismatches, temporary identities and concurrent changes.
    pub async fn unregister(
        &self,
        peer: crate::routing::VerifiedDevice,
    ) -> Result<(), RegistryError> {
        let id = peer.device_uuid;
        let Some(mut record) = self.store.get(id).await? else {
            // A profile may have been prepared without ever completing pairing.
            return Ok(());
        };
        if record.registration.key() != peer.key || record.registration.is_temporary() {
            return Err(RegistryError::Invalid);
        }
        if record.registration.status() != rdc_server_domain::EnrollmentStatus::Revoked {
            let revision = record.registration.revision();
            record
                .registration
                .revoke()
                .map_err(|_| RegistryError::Conflict)?;
            let actor = PrincipalRef::new("rdc-device".into(), id.value().to_string())
                .map_err(|_| RegistryError::Invalid)?;
            if !self
                .store
                .compare_and_swap(&record, revision, &actor)
                .await?
            {
                return Err(RegistryError::Conflict);
            }
        }
        self.routes.revoke(id).await?;
        Ok(())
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

    /// Suspend a previously approved identity while preserving all grants.
    ///
    /// # Errors
    /// Rejects invalid states, revision conflicts and persistence failures.
    pub async fn suspend(
        &self,
        actor: &Administrator,
        device_uuid: DeviceUuid,
    ) -> Result<(), RegistryError> {
        self.change_suspension(actor, device_uuid, true).await
    }

    /// Allow a suspended identity to establish a fresh authenticated route.
    ///
    /// # Errors
    /// Rejects invalid states, revision conflicts and persistence failures.
    pub async fn resume(
        &self,
        actor: &Administrator,
        device_uuid: DeviceUuid,
    ) -> Result<(), RegistryError> {
        self.change_suspension(actor, device_uuid, false).await
    }

    async fn change_suspension(
        &self,
        actor: &Administrator,
        device_uuid: DeviceUuid,
        suspend: bool,
    ) -> Result<(), RegistryError> {
        let mut record = self
            .store
            .get(device_uuid)
            .await?
            .ok_or(RegistryError::NotFound)?;
        let revision = record.registration.revision();
        let decision = if suspend {
            record.registration.suspend()
        } else {
            record.registration.resume()
        };
        decision.map_err(|_| RegistryError::Conflict)?;
        self.save(&record, revision, actor).await?;
        // Durable revision fencing rejects any previous route even when
        // another server process performs this change.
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
        if !self
            .store
            .set_grant(actor.principal(), principal, device_uuid, active)
            .await?
        {
            return Err(RegistryError::Conflict);
        }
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

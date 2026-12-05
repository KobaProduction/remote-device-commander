//! Server-owned registry and access invariants, independent of infrastructure.
pub mod route;
use std::fmt;
use uuid::Uuid;

/// A rejected domain value or state transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DomainError {
    /// A UUID must identify a resource.
    NilUuid,
    /// Text must be bounded, nonempty and free of control characters.
    InvalidText,
    /// Approval must refer to the enrolled public key.
    KeyMismatch,
    /// This lifecycle transition is not allowed.
    InvalidTransition,
}
impl fmt::Display for DomainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for DomainError {}

/// A stable, non-nil enrolled device identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeviceUuid(Uuid);
impl DeviceUuid {
    /// Validates a UUID without accepting the nil sentinel.
    ///
    /// # Errors
    /// Returns an error for a nil UUID.
    pub fn new(value: Uuid) -> Result<Self, DomainError> {
        if value.is_nil() {
            return Err(DomainError::NilUuid);
        }
        Ok(Self(value))
    }
    /// Returns the UUID value.
    #[must_use]
    pub const fn value(self) -> Uuid {
        self.0
    }
}

/// An external identity: subject values are unique only within their issuer.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PrincipalRef {
    issuer: String,
    subject: String,
}
impl PrincipalRef {
    /// Validates a bounded issuer and subject.
    ///
    /// # Errors
    /// Rejects empty, overlong or control-containing values.
    pub fn new(issuer: String, subject: String) -> Result<Self, DomainError> {
        validate_text(&issuer, 2048)?;
        validate_text(&subject, 255)?;
        Ok(Self { issuer, subject })
    }
    /// Returns the issuer identity.
    #[must_use]
    pub fn issuer(&self) -> &str {
        &self.issuer
    }
    /// Returns the issuer-scoped subject.
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }
}

/// SHA-256 digest of the public key proved at enrollment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyFingerprint([u8; 32]);
impl KeyFingerprint {
    /// Constructs a digest already verified by a cryptographic boundary adapter.
    #[must_use]
    pub const fn new(value: [u8; 32]) -> Self {
        Self(value)
    }
    /// Returns the digest bytes.
    #[must_use]
    pub const fn bytes(self) -> [u8; 32] {
        self.0
    }
}

/// Registry approval state, independent of connectivity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnrollmentStatus {
    /// Enrollment awaits an authorized decision.
    Pending,
    /// The proved identity is approved.
    Approved,
    /// Temporarily disabled by an administrator; identity and grants remain.
    Suspended,
    /// The enrollment was refused.
    Rejected,
    /// An approved identity was revoked.
    Revoked,
}

/// Registry aggregate binding approval to a specific proved key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRegistration {
    device_uuid: DeviceUuid,
    label: String,
    key: KeyFingerprint,
    status: EnrollmentStatus,
    revision: u64,
    temporary: bool,
}
impl DeviceRegistration {
    /// Creates a pending registration.
    ///
    /// # Errors
    /// Rejects invalid device labels.
    pub fn pending(
        device_uuid: DeviceUuid,
        label: String,
        key: KeyFingerprint,
    ) -> Result<Self, DomainError> {
        validate_text(&label, 128)?;
        Ok(Self {
            device_uuid,
            label,
            key,
            status: EnrollmentStatus::Pending,
            revision: 0,
            temporary: false,
        })
    }
    /// Creates a fresh, one-session temporary registration.
    ///
    /// # Errors
    /// Rejects invalid device labels.
    pub fn pending_temporary(
        device_uuid: DeviceUuid,
        label: String,
        key: KeyFingerprint,
    ) -> Result<Self, DomainError> {
        let mut record = Self::pending(device_uuid, label, key)?;
        record.temporary = true;
        Ok(record)
    }

    /// Returns whether the immutable registration lifetime is one session.
    #[must_use]
    pub const fn is_temporary(&self) -> bool {
        self.temporary
    }
    /// Approves the exact enrolled key once.
    ///
    /// # Errors
    /// Rejects changed keys or a non-pending registration.
    pub fn approve(&mut self, key: KeyFingerprint) -> Result<(), DomainError> {
        if self.status != EnrollmentStatus::Pending {
            return Err(DomainError::InvalidTransition);
        }
        if key != self.key {
            return Err(DomainError::KeyMismatch);
        }
        self.status = EnrollmentStatus::Approved;
        self.revision += 1;
        Ok(())
    }
    /// Rejects a pending registration.
    ///
    /// # Errors
    /// Rejects a decision after a previous decision.
    pub fn reject(&mut self) -> Result<(), DomainError> {
        if self.status != EnrollmentStatus::Pending {
            return Err(DomainError::InvalidTransition);
        }
        self.status = EnrollmentStatus::Rejected;
        self.revision += 1;
        Ok(())
    }
    /// Permanently revokes an approved or suspended identity.
    ///
    /// # Errors
    /// Rejects identities which have never been approved or are already revoked.
    pub fn revoke(&mut self) -> Result<(), DomainError> {
        if !matches!(
            self.status,
            EnrollmentStatus::Approved | EnrollmentStatus::Suspended
        ) {
            return Err(DomainError::InvalidTransition);
        }
        self.transition(EnrollmentStatus::Revoked)
    }

    /// Temporarily denies device connections without deleting the identity or grants.
    ///
    /// # Errors
    /// Requires an approved identity and an available revision.
    pub fn suspend(&mut self) -> Result<(), DomainError> {
        if self.status != EnrollmentStatus::Approved {
            return Err(DomainError::InvalidTransition);
        }
        self.transition(EnrollmentStatus::Suspended)
    }

    /// Re-enables a suspended identity; requires a new authenticated route.
    ///
    /// # Errors
    /// Rejects all states other than suspended, including permanent revocation.
    pub fn resume(&mut self) -> Result<(), DomainError> {
        if self.status != EnrollmentStatus::Suspended {
            return Err(DomainError::InvalidTransition);
        }
        self.transition(EnrollmentStatus::Approved)
    }

    fn transition(&mut self, status: EnrollmentStatus) -> Result<(), DomainError> {
        let revision = self
            .revision
            .checked_add(1)
            .ok_or(DomainError::InvalidTransition)?;
        self.revision = revision;
        self.status = status;
        Ok(())
    }

    /// Rehydrates a persisted registration without replaying lifecycle transitions.
    ///
    /// # Errors
    /// Rejects invalid labels and impossible state/revision combinations.
    pub fn restore(
        device_uuid: DeviceUuid,
        label: String,
        key: KeyFingerprint,
        status: EnrollmentStatus,
        revision: u64,
    ) -> Result<Self, DomainError> {
        validate_text(&label, 128)?;
        let valid = match status {
            EnrollmentStatus::Pending => revision == 0,
            EnrollmentStatus::Rejected => revision == 1,
            EnrollmentStatus::Approved => revision % 2 == 1,
            EnrollmentStatus::Suspended => revision >= 2 && revision.is_multiple_of(2),
            EnrollmentStatus::Revoked => revision >= 2,
        };
        if !valid {
            return Err(DomainError::InvalidTransition);
        }
        Ok(Self {
            device_uuid,
            label,
            key,
            status,
            revision,
            temporary: false,
        })
    }
    /// Restores a temporary registration from persisted lifetime metadata.
    ///
    /// # Errors
    /// Rejects invalid labels and state/revision combinations.
    pub fn restore_temporary(
        device_uuid: DeviceUuid,
        label: String,
        key: KeyFingerprint,
        status: EnrollmentStatus,
        revision: u64,
    ) -> Result<Self, DomainError> {
        let mut record = Self::restore(device_uuid, label, key, status, revision)?;
        record.temporary = true;
        Ok(record)
    }
    /// Returns the stable identity.
    #[must_use]
    pub const fn device_uuid(&self) -> DeviceUuid {
        self.device_uuid
    }
    /// Returns the descriptive label.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }
    /// Returns the approval state.
    #[must_use]
    pub const fn status(&self) -> EnrollmentStatus {
        self.status
    }
    /// Returns the revision for optimistic persistence.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }
    /// Returns the enrolled key digest.
    #[must_use]
    pub const fn key(&self) -> KeyFingerprint {
        self.key
    }
}

/// Durable grant incarnation, compared only within an issuer/subject/device scope.
/// The nil value is reserved for grants migrated from the historical schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrantIncarnation(Uuid);
impl GrantIncarnation {
    /// Historical or immutable fixture grant incarnation.
    pub const LEGACY: Self = Self(Uuid::nil());
    /// Wraps the persisted opaque value; this is not an authentication credential.
    #[must_use]
    pub const fn new(value: Uuid) -> Self {
        Self(value)
    }
}

/// Device-level access; a resource/session selector never grants access.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessGrant {
    principal: PrincipalRef,
    device_uuid: DeviceUuid,
    active: bool,
}
impl AccessGrant {
    /// Creates an explicit device grant.
    #[must_use]
    pub const fn new(principal: PrincipalRef, device_uuid: DeviceUuid) -> Self {
        Self {
            principal,
            device_uuid,
            active: true,
        }
    }
    /// Immediately withdraws the grant.
    pub const fn revoke(&mut self) {
        self.active = false;
    }
    /// Checks this current grant against both identity components and device.
    #[must_use]
    pub fn permits(&self, principal: &PrincipalRef, device_uuid: DeviceUuid) -> bool {
        self.active && &self.principal == principal && self.device_uuid == device_uuid
    }
}

fn validate_text(value: &str, max: usize) -> Result<(), DomainError> {
    if value.trim().is_empty() || value.len() > max || value.chars().any(char::is_control) {
        return Err(DomainError::InvalidText);
    }
    Ok(())
}

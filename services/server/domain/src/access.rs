//! Application-specific device permissions, independent of provider roles.

use crate::{device::Capability, error::DomainError, ids::DeviceId};
use std::collections::BTreeSet;

/// External subject scoped by its issuer; a name alone is not an identity.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Subject {
    issuer: String,
    subject: String,
}

impl Subject {
    /// Build a canonical identity from verified issuer and subject claims.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn new(issuer: &str, subject: &str) -> Result<Self, DomainError> {
        if issuer.trim().is_empty() || subject.trim().is_empty() {
            return Err(DomainError::EmptyValue);
        }
        if issuer.chars().any(char::is_control) || subject.chars().any(char::is_control) {
            return Err(DomainError::InvalidValue);
        }
        Ok(Self {
            issuer: issuer.to_owned(),
            subject: subject.to_owned(),
        })
    }

    /// OIDC issuer identifier.
    #[must_use]
    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    /// Subject within the issuer.
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }
}

/// Explicit device-scoped capabilities for a verified principal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessGrant {
    subject: Subject,
    device: DeviceId,
    allowed: BTreeSet<Capability>,
}

impl AccessGrant {
    /// Create a scoped grant; global implicit allow is unsupported.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn new(
        subject: Subject,
        device: DeviceId,
        allowed: BTreeSet<Capability>,
    ) -> Result<Self, DomainError> {
        if allowed.is_empty() {
            return Err(DomainError::AccessDenied);
        }
        Ok(Self {
            subject,
            device,
            allowed,
        })
    }

    /// The subject to which this grant applies.
    #[must_use]
    pub fn subject(&self) -> &Subject {
        &self.subject
    }

    /// The specific device this grant covers.
    #[must_use]
    pub const fn device(&self) -> DeviceId {
        self.device
    }

    /// Whether an exact subject, device, and capability are authorized.
    #[must_use]
    pub fn allows(&self, subject: &Subject, device: DeviceId, capability: Capability) -> bool {
        self.subject == *subject && self.device == device && self.allowed.contains(&capability)
    }
}

/// Administrative rights are separate from terminal/files permissions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdministrativeAction {
    /// Review a pending enrollment.
    ApproveDevice,
    /// Revoke device access.
    RevokeDevice,
    /// Create or revoke access grants.
    ManageGrants,
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn issuer_and_device_scope_cannot_be_bypassed() {
        let id = DeviceId::from_uuid(Uuid::from_u128(1));
        let subject = Subject::new("https://issuer-a", "alice").unwrap_or_else(|e| panic!("{e}"));
        let other = Subject::new("https://issuer-b", "alice").unwrap_or_else(|e| panic!("{e}"));
        let grant = AccessGrant::new(subject.clone(), id, BTreeSet::from([Capability::Files]))
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(grant.allows(&subject, id, Capability::Files));
        assert!(!grant.allows(&other, id, Capability::Files));
        assert!(!grant.allows(&subject, id, Capability::Terminal));
        assert!(!grant.allows(
            &subject,
            DeviceId::from_uuid(Uuid::from_u128(2)),
            Capability::Files
        ));
    }
}

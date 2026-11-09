//! Approval state and advertised device capabilities.

use crate::{error::DomainError, ids::DeviceId, label::Label};
use std::collections::BTreeSet;

/// Capabilities in the first terminal/files product profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Capability {
    /// Interactive remote terminal execution.
    Terminal,
    /// Bounded file transfer in either direction.
    Files,
}

/// Server-controlled enrollment lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceStatus {
    /// Awaiting an authenticated operator's decision.
    Pending,
    /// Approved for further authentication and scoped access checks.
    Approved,
    /// No longer eligible for remote operations.
    Revoked,
}

/// Persistent device metadata; key proof is verified in an outer adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    id: DeviceId,
    label: Label,
    status: DeviceStatus,
    capabilities: BTreeSet<Capability>,
}

impl Device {
    /// Create a pending enrollment. This does not authenticate a device.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn pending(
        id: DeviceId,
        label: &str,
        capabilities: BTreeSet<Capability>,
    ) -> Result<Self, DomainError> {
        Ok(Self {
            id,
            label: Label::new(label)?,
            status: DeviceStatus::Pending,
            capabilities,
        })
    }

    /// Persistent device identifier.
    #[must_use]
    pub const fn id(&self) -> DeviceId {
        self.id
    }

    /// Operator-readable label.
    #[must_use]
    pub fn label(&self) -> &str {
        self.label.as_str()
    }

    /// Enrollment status.
    #[must_use]
    pub const fn status(&self) -> DeviceStatus {
        self.status
    }

    /// Last advertised capabilities (not a permission grant).
    #[must_use]
    pub fn capabilities(&self) -> &BTreeSet<Capability> {
        &self.capabilities
    }

    /// Approve only a pending device; repeated approval is idempotent.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn approve(&mut self) -> Result<bool, DomainError> {
        match self.status {
            DeviceStatus::Pending => {
                self.status = DeviceStatus::Approved;
                Ok(true)
            }
            DeviceStatus::Approved => Ok(false),
            DeviceStatus::Revoked => Err(DomainError::InvalidTransition),
        }
    }

    /// Revoke a pending or approved device; revocation cannot be undone implicitly.
    pub fn revoke(&mut self) -> bool {
        if self.status == DeviceStatus::Revoked {
            return false;
        }
        self.status = DeviceStatus::Revoked;
        true
    }

    /// Reject requests unless approval and an advertised capability are both present.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn require(&self, capability: Capability) -> Result<(), DomainError> {
        if self.status != DeviceStatus::Approved {
            return Err(DomainError::DeviceNotApproved);
        }
        if !self.capabilities.contains(&capability) {
            return Err(DomainError::CapabilityUnavailable);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn pending() -> Device {
        match Device::pending(
            DeviceId::from_uuid(Uuid::from_u128(1)),
            "host",
            BTreeSet::from([Capability::Terminal]),
        ) {
            Ok(value) => value,
            Err(error) => panic!("unexpected error: {error}"),
        }
    }

    #[test]
    fn approval_and_revocation_are_one_way() {
        let mut device = pending();
        assert_eq!(
            device.require(Capability::Terminal),
            Err(DomainError::DeviceNotApproved)
        );
        assert_eq!(device.approve(), Ok(true));
        assert_eq!(device.approve(), Ok(false));
        assert_eq!(
            device.require(Capability::Files),
            Err(DomainError::CapabilityUnavailable)
        );
        assert_eq!(device.require(Capability::Terminal), Ok(()));
        assert!(device.revoke());
        assert!(!device.revoke());
        assert_eq!(device.approve(), Err(DomainError::InvalidTransition));
    }

    #[test]
    fn labels_are_bounded_and_printable() {
        let id = DeviceId::from_uuid(Uuid::from_u128(1));
        assert_eq!(
            Device::pending(id, "   ", BTreeSet::new()),
            Err(DomainError::EmptyValue)
        );
        assert_eq!(
            Device::pending(id, "a\nb", BTreeSet::new()),
            Err(DomainError::InvalidValue)
        );
    }
}

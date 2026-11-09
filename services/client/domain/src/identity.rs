//! Local enrollment lifecycle; private keys are owned by a secret-storage adapter.

use crate::{error::DomainError, ids::DeviceId};

/// Local enrollment state, independent of transport connection state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enrollment {
    /// Device has not requested enrollment.
    Unenrolled,
    /// Waiting for an operator approval and key-bound credentials.
    Pending,
    /// A verified enrollment response established an approved identity.
    Approved,
    /// Previously enrolled credential was revoked.
    Revoked,
}

/// Local persistent identity metadata; does not contain any private key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    id: DeviceId,
    enrollment: Enrollment,
}

impl Identity {
    /// Construct a fresh identity after an adapter generates and persists keys.
    #[must_use]
    pub const fn new(id: DeviceId) -> Self {
        Self {
            id,
            enrollment: Enrollment::Unenrolled,
        }
    }

    /// Device identifier.
    #[must_use]
    pub const fn id(&self) -> DeviceId {
        self.id
    }

    /// Current enrollment state.
    #[must_use]
    pub const fn enrollment(&self) -> Enrollment {
        self.enrollment
    }

    /// Record that a request was made; no automatic approval occurs.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn request_enrollment(&mut self) -> Result<(), DomainError> {
        if self.enrollment != Enrollment::Unenrolled {
            return Err(DomainError::InvalidTransition);
        }
        self.enrollment = Enrollment::Pending;
        Ok(())
    }

    /// Record verified approval from the authenticated server boundary.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn confirm_approval(&mut self) -> Result<(), DomainError> {
        if self.enrollment != Enrollment::Pending {
            return Err(DomainError::InvalidTransition);
        }
        self.enrollment = Enrollment::Approved;
        Ok(())
    }

    /// Revoke local eligibility and reject implicit re-enrollment.
    pub fn revoke(&mut self) {
        self.enrollment = Enrollment::Revoked;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;
    #[test]
    fn approval_cannot_be_self_issued_or_reused_after_revocation() {
        let mut identity = Identity::new(DeviceId::from_uuid(Uuid::from_u128(1)));
        assert_eq!(
            identity.confirm_approval(),
            Err(DomainError::InvalidTransition)
        );
        assert_eq!(identity.request_enrollment(), Ok(()));
        assert_eq!(identity.confirm_approval(), Ok(()));
        identity.revoke();
        assert_eq!(
            identity.request_enrollment(),
            Err(DomainError::InvalidTransition)
        );
    }
}

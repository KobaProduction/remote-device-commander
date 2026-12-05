//! Pairing approval boundary. Transport proof and browser authentication are
//! verified by the entry adapters; the resulting claim requires local consent.
use crate::registry::Enrollment;
use rdc_server_domain::PrincipalRef;
use std::time::Instant;

/// A short-lived pairing transaction bound to the verified device proof.
pub struct PendingPairing {
    enrollment: Enrollment,
    expires_at: Instant,
    claim: Option<PrincipalRef>,
}

/// An explicitly confirmed, single-use enrollment for the persistence boundary.
/// No ordinary inventory or login path constructs this value.
pub struct ConfirmedPairing {
    enrollment: Enrollment,
    principal: PrincipalRef,
}

/// Pairing lifecycle rejection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingError {
    /// The transaction expired and cannot grant authority.
    Expired,
    /// Another authenticated claim already owns the pending request.
    Conflict,
    /// The device has not accepted the exact authenticated account.
    Unconfirmed,
}

impl PendingPairing {
    /// Begin from a verified public device proof and a bounded deadline.
    #[must_use]
    pub const fn new(enrollment: Enrollment, expires_at: Instant) -> Self {
        Self {
            enrollment,
            expires_at,
            claim: None,
        }
    }

    /// The authenticated browser claims the transaction once.
    ///
    /// # Errors
    /// Rejects expired requests and a second, different account.
    pub fn claim(&mut self, principal: PrincipalRef, now: Instant) -> Result<(), PairingError> {
        self.check_deadline(now)?;
        if let Some(current) = &self.claim {
            return if current == &principal {
                Ok(())
            } else {
                Err(PairingError::Conflict)
            };
        }
        self.claim = Some(principal);
        Ok(())
    }

    /// Returns only the authenticated claimed account for device-side review.
    #[must_use]
    pub fn claimed_principal(&self, now: Instant) -> Option<&PrincipalRef> {
        (now < self.expires_at)
            .then_some(self.claim.as_ref())
            .flatten()
    }

    /// Consume the transaction after the device's explicit approval of the
    /// reviewed account on its independently authenticated pairing connection.
    ///
    /// # Errors
    /// An expired, unclaimed or mismatched account cannot become an enrollment.
    pub fn confirm(
        self,
        reviewed: &PrincipalRef,
        now: Instant,
    ) -> Result<ConfirmedPairing, PairingError> {
        self.check_deadline(now)?;
        let principal = self.claim.ok_or(PairingError::Unconfirmed)?;
        if &principal != reviewed {
            return Err(PairingError::Unconfirmed);
        }
        Ok(ConfirmedPairing {
            enrollment: self.enrollment,
            principal,
        })
    }

    fn check_deadline(&self, now: Instant) -> Result<(), PairingError> {
        if now >= self.expires_at {
            Err(PairingError::Expired)
        } else {
            Ok(())
        }
    }
}

impl ConfirmedPairing {
    pub(crate) fn into_parts(self) -> (Enrollment, PrincipalRef) {
        (self.enrollment, self.principal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OperatingSystem;
    use rdc_server_domain::{DeviceUuid, DomainError, KeyFingerprint};
    use std::time::Duration;

    fn pending(expires_at: Instant) -> Result<PendingPairing, DomainError> {
        Ok(PendingPairing::new(
            Enrollment {
                device_uuid: DeviceUuid::new(uuid::Uuid::from_u128(1))?,
                label: "fixture".into(),
                key: KeyFingerprint::new([1; 32]),
                csr_sha256: [2; 32],
                os: OperatingSystem::Linux,
                architecture: "x86_64".into(),
                temporary: false,
            },
            expires_at,
        ))
    }

    fn principal(issuer: &str) -> Result<PrincipalRef, DomainError> {
        PrincipalRef::new(issuer.into(), "owner".into())
    }

    #[test]
    fn only_the_first_claimed_account_can_be_confirmed() -> Result<(), Box<dyn std::error::Error>> {
        let now = Instant::now();
        let owner = principal("issuer-a")?;
        let other = principal("issuer-b")?;
        let mut pairing = pending(now + Duration::from_mins(1))?;
        assert!(pairing.claimed_principal(now).is_none());
        assert_eq!(pairing.claim(owner.clone(), now), Ok(()));
        assert_eq!(pairing.claim(owner.clone(), now), Ok(()));
        assert_eq!(
            pairing.claim(other.clone(), now),
            Err(PairingError::Conflict)
        );
        assert_eq!(pairing.claimed_principal(now), Some(&owner));
        assert!(matches!(
            pairing.confirm(&other, now),
            Err(PairingError::Unconfirmed)
        ));
        Ok(())
    }

    #[test]
    fn confirmation_consumes_the_exact_claim() -> Result<(), Box<dyn std::error::Error>> {
        let now = Instant::now();
        let owner = principal("issuer-a")?;
        let mut pairing = pending(now + Duration::from_mins(1))?;
        assert_eq!(pairing.claim(owner.clone(), now), Ok(()));
        let confirmed = pairing
            .confirm(&owner, now)
            .map_err(|error| format!("{error:?}"))?;
        let (enrollment, actual) = confirmed.into_parts();
        assert_eq!(actual, owner);
        assert_eq!(enrollment.label, "fixture");
        Ok(())
    }

    #[test]
    fn expiry_and_absent_claim_cannot_grant_access() -> Result<(), Box<dyn std::error::Error>> {
        let now = Instant::now();
        let owner = principal("issuer-a")?;
        let mut pairing = pending(now)?;
        assert_eq!(
            pairing.claim(owner.clone(), now),
            Err(PairingError::Expired)
        );
        assert!(matches!(
            pairing.confirm(&owner, now),
            Err(PairingError::Expired)
        ));
        let mut pairing = pending(now + Duration::from_secs(1))?;
        assert_eq!(pairing.claim(owner.clone(), now), Ok(()));
        let late = now + Duration::from_secs(1);
        assert!(pairing.claimed_principal(late).is_none());
        assert!(matches!(
            pairing.confirm(&owner, late),
            Err(PairingError::Expired)
        ));
        let pairing = pending(now + Duration::from_secs(1))?;
        assert!(matches!(
            pairing.confirm(&owner, now),
            Err(PairingError::Unconfirmed)
        ));
        Ok(())
    }
}

//! Registry approval and device grant behavior.
use rdc_server_domain::{
    AccessGrant, DeviceRegistration, DeviceUuid, DomainError, EnrollmentStatus, KeyFingerprint,
    PrincipalRef,
};
use uuid::Uuid;

fn device(n: u128) -> Result<DeviceUuid, DomainError> {
    DeviceUuid::new(Uuid::from_u128(n))
}
fn principal(issuer: &str) -> Result<PrincipalRef, DomainError> {
    PrincipalRef::new(issuer.into(), "alice".into())
}

#[test]
fn nil_device_and_unbounded_identity_are_rejected() {
    assert_eq!(DeviceUuid::new(Uuid::nil()), Err(DomainError::NilUuid));
    assert_eq!(
        PrincipalRef::new("issuer".into(), String::new()),
        Err(DomainError::InvalidText)
    );
    assert_eq!(
        PrincipalRef::new("issuer".into(), "x".repeat(256)),
        Err(DomainError::InvalidText)
    );
    assert_eq!(
        PrincipalRef::new("issuer".into(), "a\nb".into()),
        Err(DomainError::InvalidText)
    );
}

#[test]
fn approval_is_bound_to_proved_key_and_replay_is_rejected() -> Result<(), DomainError> {
    let key = KeyFingerprint::new([1; 32]);
    let mut registration = DeviceRegistration::pending(device(1)?, "workstation".into(), key)?;
    assert_eq!(
        registration.approve(KeyFingerprint::new([2; 32])),
        Err(DomainError::KeyMismatch)
    );
    assert_eq!(registration.status(), EnrollmentStatus::Pending);
    assert_eq!(registration.revision(), 0);
    registration.approve(key)?;
    assert_eq!(
        registration.approve(key),
        Err(DomainError::InvalidTransition)
    );
    registration.revoke()?;
    assert_eq!(
        registration.approve(key),
        Err(DomainError::InvalidTransition)
    );
    assert_eq!(registration.status(), EnrollmentStatus::Revoked);
    Ok(())
}

#[test]
fn rejection_cannot_be_replaced_by_approval() -> Result<(), DomainError> {
    let key = KeyFingerprint::new([1; 32]);
    let mut registration = DeviceRegistration::pending(device(2)?, "host".into(), key)?;
    registration.reject()?;
    assert_eq!(
        registration.approve(key),
        Err(DomainError::InvalidTransition)
    );
    assert_eq!(registration.revoke(), Err(DomainError::InvalidTransition));
    Ok(())
}

#[test]
fn grant_is_current_device_and_issuer_scoped() -> Result<(), DomainError> {
    let alice = principal("issuer-a")?;
    let mut grant = AccessGrant::new(alice.clone(), device(1)?);
    assert!(grant.permits(&alice, device(1)?));
    assert!(!grant.permits(&principal("issuer-b")?, device(1)?));
    assert!(!grant.permits(&alice, device(2)?));
    grant.revoke();
    assert!(!grant.permits(&alice, device(1)?));
    Ok(())
}

#[test]
fn labels_are_bounded() -> Result<(), DomainError> {
    assert!(
        DeviceRegistration::pending(device(1)?, " ".into(), KeyFingerprint::new([0; 32])).is_err()
    );
    assert!(
        DeviceRegistration::pending(device(1)?, "x".repeat(129), KeyFingerprint::new([0; 32]))
            .is_err()
    );
    Ok(())
}

//! Real `SQLite` migration, restart, identity-bound approval and grant persistence.
use rdc_server_adapters::{memory::MemoryStore, persistence::SeaRegistry};
use rdc_server_application::{
    AccessGrantRepository, DeviceRegistry, OperatingSystem, PortFuture,
    registry::{Administrator, Enrollment, RegistryCommands, RegistryError, RouteRevoker},
};
use rdc_server_domain::{DeviceUuid, EnrollmentStatus, KeyFingerprint, PrincipalRef};
use std::sync::Arc;
struct Routes;
impl RouteRevoker for Routes {
    fn revoke(&self, _device_uuid: DeviceUuid) -> PortFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}
fn mapped<T: std::fmt::Debug>(error: T) -> String {
    format!("{error:?}")
}
async fn assert_reopened_state_and_revoke(
    store: Arc<SeaRegistry>,
    device_uuid: DeviceUuid,
    principal: &PrincipalRef,
    administrator: &Administrator,
) -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        store
            .get(device_uuid)
            .await
            .map_err(mapped)?
            .ok_or("missing persisted enrollment")?
            .registration
            .status(),
        EnrollmentStatus::Approved
    );
    assert!(
        store
            .permits(principal, device_uuid)
            .await
            .map_err(mapped)?
    );
    let commands = RegistryCommands::new(store.clone(), Arc::new(Routes));
    commands
        .grant(administrator, principal, device_uuid, false)
        .await
        .map_err(mapped)?;
    assert!(
        !store
            .permits(principal, device_uuid)
            .await
            .map_err(mapped)?
    );
    commands
        .revoke(administrator, device_uuid)
        .await
        .map_err(mapped)?;
    assert_eq!(
        store
            .get(device_uuid)
            .await
            .map_err(mapped)?
            .ok_or("missing revoked enrollment")?
            .registration
            .status(),
        EnrollmentStatus::Revoked
    );
    assert_eq!(store.audit_count().await.map_err(mapped)?, 4);
    Ok(())
}

#[tokio::test]
async fn sqlite_reopen_preserves_proved_approval_and_current_issuer_scoped_grants()
-> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let url = format!(
        "sqlite://{}?mode=rwc",
        directory.path().join("registry.db").display()
    );
    let store = Arc::new(SeaRegistry::connect(&url).await.map_err(mapped)?);
    let device_uuid = DeviceUuid::new("00000000-0000-0000-0000-000000000001".parse()?)?;
    let principal = PrincipalRef::new("issuer-a".into(), "alice".into())?;
    let administrator =
        Administrator::verified(PrincipalRef::new("operator".into(), "local".into())?);
    let commands = RegistryCommands::new(store.clone(), Arc::new(Routes));
    commands
        .enroll(Enrollment {
            device_uuid,
            label: "real enrollment".into(),
            key: KeyFingerprint::new([1; 32]),
            csr_sha256: [2; 32],
            os: OperatingSystem::Linux,
            architecture: "aarch64".into(),
        })
        .await
        .map_err(mapped)?;
    assert!(matches!(
        commands
            .approve(
                &administrator,
                device_uuid,
                [3; 32],
                KeyFingerprint::new([1; 32])
            )
            .await,
        Err(RegistryError::Conflict)
    ));
    commands
        .approve(
            &administrator,
            device_uuid,
            [2; 32],
            KeyFingerprint::new([1; 32]),
        )
        .await
        .map_err(mapped)?;
    assert!(matches!(
        commands
            .approve(
                &administrator,
                device_uuid,
                [2; 32],
                KeyFingerprint::new([1; 32])
            )
            .await,
        Err(RegistryError::Conflict)
    ));
    commands
        .grant(&administrator, &principal, device_uuid, true)
        .await
        .map_err(mapped)?;
    assert!(
        store
            .permits(&principal, device_uuid)
            .await
            .map_err(mapped)?
    );
    let stranger = PrincipalRef::new("issuer-b".into(), "alice".into())?;
    assert!(
        !store
            .permits(&stranger, device_uuid)
            .await
            .map_err(mapped)?
    );
    drop(commands);
    Arc::try_unwrap(store)
        .map_err(|_| "unexpected store reference")?
        .close()
        .await
        .map_err(mapped)?;
    let store = Arc::new(SeaRegistry::connect(&url).await.map_err(mapped)?);
    assert_reopened_state_and_revoke(store, device_uuid, &principal, &administrator).await?;
    let _unused_projection = MemoryStore::default();
    Ok(())
}

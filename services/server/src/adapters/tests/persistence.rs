//! Real `SQLite` migration, restart, identity-bound approval and grant persistence.
use rdc_server_adapters::{memory::MemoryStore, persistence::SeaRegistry};
use rdc_server_application::{
    AccessGrantRepository, DeviceRegistry, OperatingSystem, PortFuture,
    registry::{Administrator, Enrollment, RegistryCommands, RegistryError, RouteRevoker},
};
use rdc_server_domain::{DeviceUuid, EnrollmentStatus, KeyFingerprint, PrincipalRef};
use sea_orm::{ConnectionTrait, Database, DbBackend, Statement};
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

async fn assert_single_migration_and_sealed_columns(
    url: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let database = Database::connect(url).await?;
    let columns = database
        .query_all_raw(Statement::from_string(
            DbBackend::Sqlite,
            "PRAGMA table_info(device_registration)",
        ))
        .await?
        .into_iter()
        .map(|row| row.try_get::<String>("", "name"))
        .collect::<Result<Vec<_>, _>>()?;
    for (name, expected) in [
        ("label_ciphertext", true),
        ("architecture_ciphertext", true),
        ("label", false),
        ("architecture", false),
    ] {
        assert_eq!(columns.iter().any(|column| column == name), expected);
    }
    let migration = database
        .query_one_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT COUNT(*) AS total FROM seaql_migrations",
        ))
        .await?
        .ok_or("missing initial migration")?;
    assert_eq!(migration.try_get::<i64>("", "total")?, 1);
    database.close().await?;
    Ok(())
}

fn assert_no_plaintext_in_db(
    directory: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let bytes = std::fs::read(directory.join("registry.db"))?;
    for text in [b"real enrollment".as_slice(), b"aarch64".as_slice()] {
        assert!(!bytes.windows(text.len()).any(|window| window == text));
    }
    Ok(())
}

async fn assert_incorrect_key_denied(
    url: &str,
    device_uuid: DeviceUuid,
) -> Result<(), Box<dyn std::error::Error>> {
    let wrong_key = SeaRegistry::connect_with_key(url, &"f".repeat(64))
        .await
        .map_err(mapped)?;
    assert!(wrong_key.get(device_uuid).await.is_err());
    wrong_key.close().await.map_err(mapped)?;
    Ok(())
}

async fn verify_initial_encrypted_schema(
    store: Arc<SeaRegistry>,
    url: &str,
    directory: &std::path::Path,
    device_uuid: DeviceUuid,
) -> Result<Arc<SeaRegistry>, Box<dyn std::error::Error>> {
    Arc::try_unwrap(store)
        .map_err(|_| "unexpected store reference")?
        .close()
        .await
        .map_err(mapped)?;
    assert_single_migration_and_sealed_columns(url).await?;
    assert_no_plaintext_in_db(directory)?;
    assert_incorrect_key_denied(url, device_uuid).await?;
    let reopened = Arc::new(
        SeaRegistry::connect_with_key(url, &"a".repeat(64))
            .await
            .map_err(mapped)?,
    );
    let device = reopened
        .get(device_uuid)
        .await
        .map_err(mapped)?
        .ok_or("reopened encrypted device missing")?;
    assert_eq!(device.registration.label(), "real enrollment");
    assert_eq!(device.architecture, "aarch64");
    Ok(reopened)
}

#[tokio::test]
async fn sqlite_reopen_preserves_proved_approval_and_current_issuer_scoped_grants()
-> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let url = format!(
        "sqlite://{}?mode=rwc",
        directory.path().join("registry.db").display()
    );
    let store = Arc::new(
        SeaRegistry::connect_with_key(&url, &"a".repeat(64))
            .await
            .map_err(mapped)?,
    );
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
    let saved = store
        .get(device_uuid)
        .await
        .map_err(mapped)?
        .ok_or("missing device")?;
    assert_eq!(saved.registration.label(), "real enrollment");
    assert_eq!(saved.architecture, "aarch64");
    let stranger = PrincipalRef::new("issuer-b".into(), "alice".into())?;
    assert!(
        !store
            .permits(&stranger, device_uuid)
            .await
            .map_err(mapped)?
    );
    drop(commands);
    let store = verify_initial_encrypted_schema(store, &url, directory.path(), device_uuid).await?;
    assert_reopened_state_and_revoke(store, device_uuid, &principal, &administrator).await?;
    let _unused_projection = MemoryStore::default();
    Ok(())
}

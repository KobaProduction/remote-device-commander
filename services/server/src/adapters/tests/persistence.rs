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

async fn assert_migrations_and_sealed_columns(url: &str) -> Result<(), Box<dyn std::error::Error>> {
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
        ("terminal_limit", true),
        ("client_version", true),
        ("release_channel", true),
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
    assert_eq!(migration.try_get::<i64>("", "total")?, 10);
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
    assert_migrations_and_sealed_columns(url).await?;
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

fn confirmed_pairing(
    device_uuid: DeviceUuid,
    principal: &PrincipalRef,
) -> Result<rdc_server_application::pairing::ConfirmedPairing, Box<dyn std::error::Error>> {
    confirmed_pairing_with_lifetime(device_uuid, principal, false)
}

fn confirmed_pairing_with_lifetime(
    device_uuid: DeviceUuid,
    principal: &PrincipalRef,
    temporary: bool,
) -> Result<rdc_server_application::pairing::ConfirmedPairing, Box<dyn std::error::Error>> {
    use rdc_server_application::pairing::PendingPairing;
    use std::time::{Duration, Instant};
    let now = Instant::now();
    let mut pending = PendingPairing::new(
        Enrollment {
            device_uuid,
            label: "paired device".into(),
            key: KeyFingerprint::new([5; 32]),
            csr_sha256: [6; 32],
            os: OperatingSystem::Linux,
            architecture: "x86_64".into(),
            temporary,
        },
        now + Duration::from_mins(1),
    );
    pending.claim(principal.clone(), now).map_err(mapped)?;
    pending
        .confirm(principal, now)
        .map_err(|error| mapped(error).into())
}

#[tokio::test]
async fn temporary_leases_are_single_use_and_restart_preserves_permanent_devices()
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
    let commands = RegistryCommands::new(store.clone(), Arc::new(Routes));
    let owner = PrincipalRef::new("issuer-a".into(), "alice".into())?;
    let permanent = DeviceUuid::new(uuid::Uuid::new_v4())?;
    let temporary = DeviceUuid::new(uuid::Uuid::new_v4())?;
    let orphan = DeviceUuid::new(uuid::Uuid::new_v4())?;
    for (device, transient) in [(permanent, false), (temporary, true), (orphan, true)] {
        commands
            .complete_pairing(confirmed_pairing_with_lifetime(device, &owner, transient)?)
            .await
            .map_err(mapped)?;
    }
    assert_eq!(
        store.terminal_limit(permanent).await.map_err(mapped)?,
        Some(4)
    );
    store
        .set_terminal_limit(permanent, 10)
        .await
        .map_err(mapped)?;
    assert_eq!(
        store.terminal_limit(permanent).await.map_err(mapped)?,
        Some(10)
    );
    assert!(store.set_terminal_limit(permanent, 11).await.is_err());
    let now = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis(),
    )?;
    assert!(
        store
            .claim_temporary(temporary, now)
            .await
            .map_err(mapped)?
    );
    assert!(
        !store
            .claim_temporary(temporary, now)
            .await
            .map_err(mapped)?
    );
    assert!(
        store
            .renew_temporary(temporary, now + 1)
            .await
            .map_err(mapped)?
    );
    assert!(
        !store
            .renew_temporary(temporary, now + 60_002)
            .await
            .map_err(mapped)?
    );
    store.retire_temporary(temporary).await.map_err(mapped)?;
    assert!(store.get(temporary).await.map_err(mapped)?.is_none());
    assert!(!store.permits(&owner, temporary).await.map_err(mapped)?);
    assert_eq!(
        commands
            .complete_pairing(confirmed_pairing_with_lifetime(temporary, &owner, true)?)
            .await,
        Err(RegistryError::Conflict)
    );
    store.retire_all_temporary().await.map_err(mapped)?;
    assert!(store.get(orphan).await.map_err(mapped)?.is_none());
    assert!(!store.permits(&owner, orphan).await.map_err(mapped)?);
    assert!(store.permits(&owner, permanent).await.map_err(mapped)?);
    assert!(store.get(permanent).await.map_err(mapped)?.is_some());
    Ok(())
}

#[tokio::test]
async fn exclusive_grant_can_move_to_another_account_after_unlink()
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
    let commands = RegistryCommands::new(store.clone(), Arc::new(Routes));
    let device = DeviceUuid::new(uuid::Uuid::new_v4())?;
    let owner = PrincipalRef::new("issuer-a".into(), "alice".into())?;
    let other = PrincipalRef::new("issuer-b".into(), "alice".into())?;
    let admin = Administrator::verified(PrincipalRef::new("fixture".into(), "admin".into())?);
    commands
        .complete_pairing(confirmed_pairing(device, &owner)?)
        .await
        .map_err(mapped)?;
    let original = store
        .get(device)
        .await
        .map_err(mapped)?
        .ok_or("missing device")?;
    let first = active_grant(&store, &owner, device).await?;
    assert_eq!(
        commands.grant(&admin, &other, device, true).await,
        Err(RegistryError::Conflict)
    );
    assert_eq!(
        commands
            .complete_relink(confirmed_pairing(device, &other)?)
            .await,
        Err(RegistryError::Conflict)
    );
    assert_eq!(active_grant(&store, &owner, device).await?, first);
    assert!(!store.permits(&other, device).await.map_err(mapped)?);
    commands.unlink(&owner, device).await.map_err(mapped)?;
    assert!(!store.permits(&owner, device).await.map_err(mapped)?);
    commands
        .complete_relink(confirmed_pairing(device, &other)?)
        .await
        .map_err(mapped)?;
    assert!(store.permits(&other, device).await.map_err(mapped)?);
    assert!(!store.permits(&owner, device).await.map_err(mapped)?);
    assert_eq!(
        commands
            .complete_relink(confirmed_pairing(device, &owner)?)
            .await,
        Err(RegistryError::Conflict)
    );
    let current = store
        .get(device)
        .await
        .map_err(mapped)?
        .ok_or("missing device")?;
    assert_eq!(current.registration.key(), original.registration.key());
    assert_eq!(
        current.registration.revision(),
        original.registration.revision()
    );
    commands.unlink(&other, device).await.map_err(mapped)?;
    commands
        .complete_relink(confirmed_pairing(device, &owner)?)
        .await
        .map_err(mapped)?;
    assert_ne!(active_grant(&store, &owner, device).await?, first);
    commands.unlink(&owner, device).await.map_err(mapped)?;
    commands
        .grant(&admin, &owner, device, false)
        .await
        .map_err(mapped)?;
    assert_eq!(
        commands
            .complete_relink(confirmed_pairing(device, &owner)?)
            .await,
        Err(RegistryError::Conflict)
    );
    assert_eq!(
        commands
            .complete_relink(confirmed_pairing(device, &other)?)
            .await,
        Err(RegistryError::Conflict)
    );
    commands.revoke(&admin, device).await.map_err(mapped)?;
    assert_eq!(
        commands
            .complete_relink(confirmed_pairing(device, &other)?)
            .await,
        Err(RegistryError::Conflict)
    );
    Ok(())
}

#[tokio::test]
async fn concurrent_rebinding_has_only_one_winner() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let url = format!(
        "sqlite://{}?mode=rwc",
        directory.path().join("registry.db").display()
    );
    let root = "a".repeat(64);
    let store = Arc::new(
        SeaRegistry::connect_with_key(&url, &root)
            .await
            .map_err(mapped)?,
    );
    let writer = Arc::new(
        SeaRegistry::connect_with_key(&url, &root)
            .await
            .map_err(mapped)?,
    );
    let first = RegistryCommands::new(store.clone(), Arc::new(Routes));
    let second = RegistryCommands::new(writer, Arc::new(Routes));
    let a = PrincipalRef::new("issuer".into(), "first".into())?;
    let b = PrincipalRef::new("issuer".into(), "second".into())?;
    let c = PrincipalRef::new("issuer".into(), "third".into())?;
    let device = DeviceUuid::new(uuid::Uuid::new_v4())?;
    first
        .complete_pairing(confirmed_pairing(device, &a)?)
        .await
        .map_err(mapped)?;
    assert!(!first.relink_available(device).await.map_err(mapped)?);
    first.unlink(&a, device).await.map_err(mapped)?;
    assert!(first.relink_available(device).await.map_err(mapped)?);
    let (left, right) = tokio::join!(
        first.complete_relink(confirmed_pairing(device, &b)?),
        second.complete_relink(confirmed_pairing(device, &c)?)
    );
    assert!(matches!(
        (left, right),
        (Ok(()), Err(RegistryError::Conflict)) | (Err(RegistryError::Conflict), Ok(()))
    ));
    assert_ne!(
        store.permits(&b, device).await.map_err(mapped)?,
        store.permits(&c, device).await.map_err(mapped)?
    );
    assert!(!store.permits(&a, device).await.map_err(mapped)?);
    assert!(!first.relink_available(device).await.map_err(mapped)?);
    // Raw writes cannot bypass the persisted invariant either.
    let db = Database::connect(&url).await?;
    let result = db
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "UPDATE access_grant SET active = TRUE WHERE device_uuid = ? AND subject = 'first'",
            [device.value().to_string().into()],
        ))
        .await;
    assert!(result.is_err());
    db.close().await?;
    Ok(())
}

#[tokio::test]
async fn bulk_unlink_preserves_other_accounts_and_administrative_revocations()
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
    let commands = RegistryCommands::new(store.clone(), Arc::new(Routes));
    let owner = PrincipalRef::new("issuer-a".into(), "alice".into())?;
    let other = PrincipalRef::new("issuer-b".into(), "alice".into())?;
    let admin = Administrator::verified(PrincipalRef::new("fixture".into(), "admin".into())?);
    let a = DeviceUuid::new(uuid::Uuid::new_v4())?;
    let b = DeviceUuid::new(uuid::Uuid::new_v4())?;
    let revoked = DeviceUuid::new(uuid::Uuid::new_v4())?;
    for device in [a, b, revoked] {
        commands
            .complete_pairing(confirmed_pairing(device, &owner)?)
            .await
            .map_err(mapped)?;
    }
    let other_device = DeviceUuid::new(uuid::Uuid::new_v4())?;
    commands
        .complete_pairing(confirmed_pairing(other_device, &other)?)
        .await
        .map_err(mapped)?;
    commands
        .grant(&admin, &owner, revoked, false)
        .await
        .map_err(mapped)?;
    let before = store.audit_count().await.map_err(mapped)?;
    commands.unlink_all(&owner).await.map_err(mapped)?;
    assert_eq!(store.audit_count().await.map_err(mapped)?, before + 2);
    for device in [a, b, revoked] {
        assert!(!store.permits(&owner, device).await.map_err(mapped)?);
    }
    assert!(store.permits(&other, other_device).await.map_err(mapped)?);
    commands.unlink_all(&owner).await.map_err(mapped)?;
    assert_eq!(store.audit_count().await.map_err(mapped)?, before + 2);
    assert_eq!(
        commands
            .complete_relink(confirmed_pairing(revoked, &owner)?)
            .await,
        Err(RegistryError::Conflict)
    );
    for device in [a, b] {
        commands
            .complete_relink(confirmed_pairing(device, &owner)?)
            .await
            .map_err(mapped)?;
        assert!(store.permits(&owner, device).await.map_err(mapped)?);
    }
    Ok(())
}

#[tokio::test]
async fn grant_incarnation_survives_reopen_but_not_unlink_or_admin_regrant()
-> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let url = format!(
        "sqlite://{}?mode=rwc",
        directory.path().join("registry.db").display()
    );
    let root = "a".repeat(64);
    let store = Arc::new(
        SeaRegistry::connect_with_key(&url, &root)
            .await
            .map_err(mapped)?,
    );
    let writer = Arc::new(
        SeaRegistry::connect_with_key(&url, &root)
            .await
            .map_err(mapped)?,
    );
    let commands = RegistryCommands::new(writer, Arc::new(Routes));
    let owner = PrincipalRef::new("issuer-a".into(), "alice".into())?;
    let other = PrincipalRef::new("issuer-b".into(), "alice".into())?;
    let admin = Administrator::verified(PrincipalRef::new("fixture".into(), "admin".into())?);
    let device = DeviceUuid::new(uuid::Uuid::new_v4())?;
    commands
        .complete_pairing(confirmed_pairing(device, &owner)?)
        .await
        .map_err(mapped)?;
    let other_device = DeviceUuid::new(uuid::Uuid::new_v4())?;
    commands
        .complete_pairing(confirmed_pairing(other_device, &other)?)
        .await
        .map_err(mapped)?;
    let first = active_grant(&store, &owner, device).await?;
    let other_first = active_grant(&store, &other, other_device).await?;
    assert_ne!(first, rdc_server_domain::GrantIncarnation::LEGACY);
    commands.unlink(&owner, device).await.map_err(mapped)?;
    assert_eq!(
        store
            .active_incarnation(&owner, device)
            .await
            .map_err(mapped)?,
        None
    );
    commands
        .complete_relink(confirmed_pairing(device, &owner)?)
        .await
        .map_err(mapped)?;
    let second = active_grant(&store, &owner, device).await?;
    assert_ne!(first, second);
    commands
        .grant(&admin, &owner, device, false)
        .await
        .map_err(mapped)?;
    commands
        .grant(&admin, &owner, device, true)
        .await
        .map_err(mapped)?;
    let third = active_grant(&store, &owner, device).await?;
    assert_ne!(first, third);
    assert_ne!(second, third);
    assert_eq!(
        store
            .active_incarnation(&other, other_device)
            .await
            .map_err(mapped)?,
        Some(other_first)
    );
    commands.unlink_all(&owner).await.map_err(mapped)?;
    commands
        .complete_relink(confirmed_pairing(device, &owner)?)
        .await
        .map_err(mapped)?;
    let fourth = active_grant(&store, &owner, device).await?;
    assert_ne!(third, fourth);
    let reopened = SeaRegistry::connect_with_key(&url, &root)
        .await
        .map_err(mapped)?;
    assert_eq!(
        reopened
            .active_incarnation(&owner, device)
            .await
            .map_err(mapped)?,
        Some(fourth)
    );
    assert_eq!(
        reopened
            .active_incarnation(&other, other_device)
            .await
            .map_err(mapped)?,
        Some(other_first)
    );
    reopened.close().await.map_err(mapped)?;
    Ok(())
}

#[tokio::test]
async fn consistent_sqlite_backup_restores_identity_grants_and_history()
-> Result<(), Box<dyn std::error::Error>> {
    use rdc_server_application::activity::{
        ActivityRepository, OperationKind, OperationOutcome, OperationRecord,
    };
    let directory = tempfile::tempdir()?;
    let source = directory.path().join("registry.db");
    let snapshot = directory.path().join("backup.db");
    let url = format!("sqlite://{}?mode=rwc", source.display());
    let restored_url = format!("sqlite://{}?mode=rw", snapshot.display());
    let root = "a".repeat(64);
    let store = Arc::new(
        SeaRegistry::connect_with_key(&url, &root)
            .await
            .map_err(mapped)?,
    );
    let commands = RegistryCommands::new(store.clone(), Arc::new(Routes));
    let owner = PrincipalRef::new("issuer-a".into(), "owner".into())?;
    let other = PrincipalRef::new("issuer-b".into(), "owner".into())?;
    let admin = Administrator::verified(PrincipalRef::new("fixture".into(), "admin".into())?);
    let active = DeviceUuid::new(uuid::Uuid::new_v4())?;
    let unlinked = DeviceUuid::new(uuid::Uuid::new_v4())?;
    let revoked = DeviceUuid::new(uuid::Uuid::new_v4())?;
    let temporary = DeviceUuid::new(uuid::Uuid::new_v4())?;
    for (device, transient) in [
        (active, false),
        (unlinked, false),
        (revoked, false),
        (temporary, true),
    ] {
        commands
            .complete_pairing(confirmed_pairing_with_lifetime(device, &owner, transient)?)
            .await
            .map_err(mapped)?;
    }
    assert_eq!(
        commands.grant(&admin, &other, active, true).await,
        Err(RegistryError::Conflict)
    );
    commands
        .grant(&admin, &other, active, false)
        .await
        .map_err(mapped)?;
    commands.unlink(&owner, unlinked).await.map_err(mapped)?;
    commands.revoke(&admin, revoked).await.map_err(mapped)?;
    let incarnation = active_grant(&store, &owner, active).await?;
    let audit_count = store.audit_count().await.map_err(mapped)?;
    store
        .append(
            &owner,
            OperationRecord {
                operation: OperationKind::StartProcess,
                device_uuid: Some(active),
                outcome: OperationOutcome::Ok,
                duration_ms: 17,
            },
        )
        .await
        .map_err(mapped)?;

    // A consistent SQLite snapshot includes committed WAL data even with
    // other connections open. Never copy just the active main DB file.
    let connection = Database::connect(&url).await?;
    connection
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "VACUUM INTO ?",
            [snapshot.to_string_lossy().into_owned().into()],
        ))
        .await?;
    connection.close().await?;
    let restored = SeaRegistry::connect_with_key(&restored_url, &root)
        .await
        .map_err(mapped)?;
    assert_eq!(restored.audit_count().await.map_err(mapped)?, audit_count);
    assert_eq!(active_grant(&restored, &owner, active).await?, incarnation);
    assert!(!restored.permits(&other, active).await.map_err(mapped)?);
    assert!(!restored.permits(&owner, unlinked).await.map_err(mapped)?);
    assert_restored_registrations(&restored, active, revoked).await?;
    let stats = restored
        .usage_stats(&owner, Some(active))
        .await
        .map_err(mapped)?;
    assert_eq!(stats.counts.total(), 1);
    assert_eq!(stats.counts.mean_duration_ms(), Some(17));
    assert_eq!(
        restored
            .usage_stats(&other, None)
            .await
            .map_err(mapped)?
            .counts
            .total(),
        0
    );

    // Normal startup retires temporary registrations, including restored ones.
    restored.retire_all_temporary().await.map_err(mapped)?;
    assert!(restored.get(temporary).await.map_err(mapped)?.is_none());
    assert!(!restored.permits(&owner, temporary).await.map_err(mapped)?);
    assert!(restored.permits(&owner, active).await.map_err(mapped)?);
    assert!(store.get(temporary).await.map_err(mapped)?.is_some());
    restored.close().await.map_err(mapped)?;
    assert_incorrect_key_denied(&restored_url, active).await?;
    Ok(())
}

async fn assert_restored_registrations(
    store: &SeaRegistry,
    active: DeviceUuid,
    revoked: DeviceUuid,
) -> Result<(), Box<dyn std::error::Error>> {
    let device = store
        .get(active)
        .await
        .map_err(mapped)?
        .ok_or("missing restored identity")?;
    assert_eq!(device.registration.status(), EnrollmentStatus::Approved);
    assert_eq!(device.registration.key(), KeyFingerprint::new([5; 32]));
    assert_eq!(device.registration.label(), "paired device");
    assert_eq!(device.architecture, "x86_64");
    assert_eq!(
        store
            .get(revoked)
            .await
            .map_err(mapped)?
            .ok_or("missing revocation")?
            .registration
            .status(),
        EnrollmentStatus::Revoked
    );
    Ok(())
}

async fn active_grant(
    store: &SeaRegistry,
    principal: &PrincipalRef,
    device: DeviceUuid,
) -> Result<rdc_server_domain::GrantIncarnation, Box<dyn std::error::Error>> {
    Ok(store
        .active_incarnation(principal, device)
        .await
        .map_err(mapped)?
        .ok_or("missing active grant")?)
}

#[tokio::test]
async fn separate_admin_writer_suspends_and_resumes_without_reviving_old_routes()
-> Result<(), Box<dyn std::error::Error>> {
    use rdc_server_adapters::live_routes::{LiveRoutes, SystemClock};
    use rdc_server_application::{
        Capabilities, ConnectionDirectory,
        routing::{ConnectionLifecycle, ConnectionOffer, RoutingError, VerifiedDevice},
        terminals::CurrentTerminalRoute,
    };
    use rdc_server_domain::route::{DeviceBootUuid, ServerEpochUuid};
    let directory = tempfile::tempdir()?;
    let url = format!(
        "sqlite://{}?mode=rwc",
        directory.path().join("registry.db").display()
    );
    let root = "a".repeat(64);
    let store = Arc::new(
        SeaRegistry::connect_with_key(&url, &root)
            .await
            .map_err(mapped)?,
    );
    let writer = Arc::new(
        SeaRegistry::connect_with_key(&url, &root)
            .await
            .map_err(mapped)?,
    );
    let commands = RegistryCommands::new(writer, Arc::new(Routes));
    let owner = PrincipalRef::new("fixture".into(), "owner".into())?;
    let administrator =
        Administrator::verified(PrincipalRef::new("fixture".into(), "admin".into())?);
    let device_uuid = DeviceUuid::new(uuid::Uuid::new_v4())?;
    commands
        .complete_pairing(confirmed_pairing(device_uuid, &owner)?)
        .await
        .map_err(mapped)?;
    let grant = active_grant(&store, &owner, device_uuid).await?;
    let before = store.audit_count().await.map_err(mapped)?;
    let key = store
        .get(device_uuid)
        .await
        .map_err(mapped)?
        .ok_or("missing device")?
        .registration
        .key();
    let routes = Arc::new(LiveRoutes::new(
        ServerEpochUuid::new(uuid::Uuid::new_v4())?,
        store.clone(),
    ));
    let lifecycle = ConnectionLifecycle::new(
        store.clone(),
        routes.clone(),
        Arc::new(SystemClock::default()),
    );
    let device = VerifiedDevice {
        device_uuid,
        key,
        expires_unix_ms: u64::MAX,
    };
    let offer = ConnectionOffer {
        boot_uuid: DeviceBootUuid::new(uuid::Uuid::new_v4())?,
        capabilities: Capabilities {
            terminal: true,
            files: true,
            http_proxy: true,
        },
    };
    let first = lifecycle.connect(device, offer).await.map_err(mapped)?;
    commands
        .suspend(&administrator, device_uuid)
        .await
        .map_err(mapped)?;
    assert_eq!(
        lifecycle.connect(device, offer).await,
        Err(RoutingError::Unauthenticated)
    );
    // No route lookup/heartbeat between the two decisions: the old lease must
    // be rejected even when the approved state has already returned.
    commands
        .resume(&administrator, device_uuid)
        .await
        .map_err(mapped)?;
    assert!(!routes.is_current(first).await.map_err(mapped)?);
    assert_eq!(routes.current(device_uuid).await.map_err(mapped)?, None);
    assert!(!routes.projection(device_uuid).await.map_err(mapped)?.online);
    assert_eq!(active_grant(&store, &owner, device_uuid).await?, grant);
    let second = lifecycle.connect(device, offer).await.map_err(mapped)?;
    assert!(second.generation > first.generation);
    commands
        .suspend(&administrator, device_uuid)
        .await
        .map_err(mapped)?;
    assert!(!routes.projection(device_uuid).await.map_err(mapped)?.online);
    commands
        .revoke(&administrator, device_uuid)
        .await
        .map_err(mapped)?;
    assert_eq!(
        commands.resume(&administrator, device_uuid).await,
        Err(RegistryError::Conflict)
    );
    assert_final_revocation(&store, device_uuid, key).await?;
    assert_eq!(store.audit_count().await.map_err(mapped)?, before + 4);
    assert_eq!(active_grant(&store, &owner, device_uuid).await?, grant);
    Ok(())
}

async fn assert_final_revocation(
    store: &SeaRegistry,
    device_uuid: DeviceUuid,
    key: KeyFingerprint,
) -> Result<(), Box<dyn std::error::Error>> {
    let record = store
        .get(device_uuid)
        .await
        .map_err(mapped)?
        .ok_or("missing registration")?
        .registration;
    assert_eq!(record.status(), EnrollmentStatus::Revoked);
    assert_eq!(record.revision(), 5);
    assert_eq!(record.key(), key);
    Ok(())
}

#[tokio::test]
async fn aliases_are_unique_per_account_and_release_on_unlink()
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
    let commands = RegistryCommands::new(store.clone(), Arc::new(Routes));
    let owner = PrincipalRef::new("fixture".into(), "owner".into())?;
    let first = DeviceUuid::new("10000000-0000-4000-8000-000000000001".parse()?)?;
    let second = DeviceUuid::new("10000000-0000-4000-8000-000000000002".parse()?)?;
    for device in [first, second] {
        commands
            .complete_pairing(confirmed_pairing(device, &owner)?)
            .await
            .map_err(mapped)?;
    }
    store
        .set_alias(&owner, first, "Workstation")
        .await
        .map_err(mapped)?;
    assert_eq!(
        store.alias(&owner, first).await.map_err(mapped)?.as_deref(),
        Some("Workstation")
    );
    assert!(
        store
            .set_alias(&owner, second, "workstation")
            .await
            .is_err()
    );
    store
        .record_client_version(first, "0.1.39", "stable")
        .await
        .map_err(mapped)?;
    assert_eq!(
        store.client_metadata(first).await.map_err(mapped)?,
        (Some("0.1.39".into()), Some("stable".into()))
    );
    let race_first = store.set_alias(&owner, first, "Shared");
    let race_second = store.set_alias(&owner, second, "shared");
    let (a, b) = tokio::join!(race_first, race_second);
    assert_ne!(
        a.is_ok(),
        b.is_ok(),
        "concurrent aliases must have one winner"
    );
    store
        .set_alias(&owner, first, "Workstation")
        .await
        .map_err(mapped)?;
    commands.unlink(&owner, first).await.map_err(mapped)?;
    store
        .set_alias(&owner, second, "workstation")
        .await
        .map_err(mapped)?;
    assert_eq!(store.alias(&owner, first).await.map_err(mapped)?, None);
    assert_eq!(
        store
            .alias(&owner, second)
            .await
            .map_err(mapped)?
            .as_deref(),
        Some("workstation")
    );
    Ok(())
}

#[tokio::test]
async fn bulk_unlink_rolls_back_all_grants_when_later_audit_fails()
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
    let commands = RegistryCommands::new(store.clone(), Arc::new(Routes));
    let owner = PrincipalRef::new("fixture".into(), "owner".into())?;
    let a = DeviceUuid::new("10000000-0000-4000-8000-000000000001".parse()?)?;
    let b = DeviceUuid::new("10000000-0000-4000-8000-000000000002".parse()?)?;
    for device in [a, b] {
        commands
            .complete_pairing(confirmed_pairing(device, &owner)?)
            .await
            .map_err(mapped)?;
    }
    let before = store.audit_count().await.map_err(mapped)?;
    let fixture_db = Database::connect(&url).await?;
    fixture_db.execute_unprepared("CREATE TRIGGER reject_second_unlink BEFORE INSERT ON audit_event WHEN NEW.kind = 'access.unlinked' AND NEW.device_uuid = '10000000-0000-4000-8000-000000000002' BEGIN SELECT RAISE(ABORT, 'fixture failure'); END").await?;
    fixture_db.close().await?;
    assert_eq!(
        commands.unlink_all(&owner).await,
        Err(RegistryError::Unavailable)
    );
    for device in [a, b] {
        assert!(store.permits(&owner, device).await.map_err(mapped)?);
    }
    assert_eq!(store.audit_count().await.map_err(mapped)?, before);
    Ok(())
}

#[tokio::test]
async fn confirmed_pairing_persists_approval_and_only_the_confirmed_account_atomically()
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
    let commands = RegistryCommands::new(store.clone(), Arc::new(Routes));
    let device_uuid = DeviceUuid::new("10000000-0000-4000-8000-000000000001".parse()?)?;
    let alice = PrincipalRef::new("issuer-a".into(), "alice".into())?;
    let stranger = PrincipalRef::new("issuer-b".into(), "alice".into())?;
    commands
        .complete_pairing(confirmed_pairing(device_uuid, &alice)?)
        .await
        .map_err(mapped)?;
    assert_eq!(
        store
            .get(device_uuid)
            .await
            .map_err(mapped)?
            .ok_or("missing device")?
            .registration
            .status(),
        EnrollmentStatus::Approved
    );
    assert!(store.permits(&alice, device_uuid).await.map_err(mapped)?);
    assert!(
        !store
            .permits(&stranger, device_uuid)
            .await
            .map_err(mapped)?
    );
    assert_eq!(
        commands
            .complete_pairing(confirmed_pairing(device_uuid, &stranger)?)
            .await,
        Err(RegistryError::Conflict)
    );
    assert!(
        !store
            .permits(&stranger, device_uuid)
            .await
            .map_err(mapped)?
    );
    assert_eq!(store.audit_count().await.map_err(mapped)?, 2);
    drop(commands);
    Arc::try_unwrap(store)
        .map_err(|_| "unexpected store reference")?
        .close()
        .await
        .map_err(mapped)?;
    let reopened = SeaRegistry::connect_with_key(&url, &"a".repeat(64))
        .await
        .map_err(mapped)?;
    assert!(
        reopened
            .permits(&alice, device_uuid)
            .await
            .map_err(mapped)?
    );
    assert_eq!(
        reopened
            .get(device_uuid)
            .await
            .map_err(mapped)?
            .ok_or("missing reopened device")?
            .registration
            .status(),
        EnrollmentStatus::Approved
    );
    Ok(())
}

#[tokio::test]
async fn failed_pairing_grant_does_not_leave_an_approved_or_pending_device()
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
    let fixture_db = Database::connect(&url).await?;
    fixture_db.execute_unprepared("CREATE TRIGGER reject_test_grant BEFORE INSERT ON access_grant BEGIN SELECT RAISE(ABORT, 'fixture failure'); END").await?;
    fixture_db.close().await?;
    let commands = RegistryCommands::new(store.clone(), Arc::new(Routes));
    let device_uuid = DeviceUuid::new("10000000-0000-4000-8000-000000000002".parse()?)?;
    let principal = PrincipalRef::new("issuer".into(), "owner".into())?;
    assert_eq!(
        commands
            .complete_pairing(confirmed_pairing(device_uuid, &principal)?)
            .await,
        Err(RegistryError::Unavailable)
    );
    assert!(store.get(device_uuid).await.map_err(mapped)?.is_none());
    assert!(
        !store
            .permits(&principal, device_uuid)
            .await
            .map_err(mapped)?
    );
    assert_eq!(store.audit_count().await.map_err(mapped)?, 0);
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
            temporary: false,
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

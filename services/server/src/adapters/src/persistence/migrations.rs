//! Versioned portable migrations; automatic schema synchronization is never used.
use sea_orm_migration::prelude::*;
pub struct Migrator;
#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(M0001),
            Box::new(M0002),
            Box::new(M0003),
            Box::new(M0004),
            Box::new(M0005),
            Box::new(M0006),
            Box::new(M0007),
            Box::new(M0008),
            Box::new(super::terminal_limit_migration::M0009),
            Box::new(super::device_metadata_migration::M0010),
        ]
    }
}
async fn create_audit_event_table(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .create_table(
            Table::create()
                .table(Alias::new("audit_event"))
                .col(
                    ColumnDef::new(Alias::new("audit_uuid"))
                        .string_len(36)
                        .not_null()
                        .primary_key(),
                )
                .col(
                    ColumnDef::new(Alias::new("recorded_unix_ms"))
                        .big_integer()
                        .not_null(),
                )
                .col(
                    ColumnDef::new(Alias::new("issuer"))
                        .string_len(2048)
                        .not_null(),
                )
                .col(
                    ColumnDef::new(Alias::new("subject"))
                        .string_len(255)
                        .not_null(),
                )
                .col(
                    ColumnDef::new(Alias::new("device_uuid"))
                        .string_len(36)
                        .not_null(),
                )
                .col(ColumnDef::new(Alias::new("kind")).string_len(32).not_null())
                .to_owned(),
        )
        .await?;
    Ok(())
}

struct M0002;
impl MigrationName for M0002 {
    fn name(&self) -> &'static str {
        "m0002_self_unlink_recovery"
    }
}
#[async_trait::async_trait]
impl MigrationTrait for M0002 {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("access_grant"))
                    .add_column(
                        ColumnDef::new(Alias::new("relink_allowed"))
                            .boolean()
                            .not_null()
                            .default(false),
                    )
                    .to_owned(),
            )
            .await
    }
    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("access_grant"))
                    .drop_column(Alias::new("relink_allowed"))
                    .to_owned(),
            )
            .await
    }
}

struct M0003;
impl MigrationName for M0003 {
    fn name(&self) -> &'static str {
        "m0003_grant_incarnation"
    }
}
#[async_trait::async_trait]
impl MigrationTrait for M0003 {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("access_grant"))
                    .add_column(
                        ColumnDef::new(Alias::new("incarnation"))
                            .string_len(36)
                            .not_null()
                            .default("00000000-0000-0000-0000-000000000000"),
                    )
                    .to_owned(),
            )
            .await
    }
    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("access_grant"))
                    .drop_column(Alias::new("incarnation"))
                    .to_owned(),
            )
            .await
    }
}

struct M0004;
impl MigrationName for M0004 {
    fn name(&self) -> &'static str {
        "m0004_operation_activity"
    }
}
#[async_trait::async_trait]
impl MigrationTrait for M0004 {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(Alias::new("operation_activity"))
                    .col(
                        ColumnDef::new(Alias::new("activity_uuid"))
                            .string_len(36)
                            .not_null()
                            .primary_key(),
                    )
                    .col(
                        ColumnDef::new(Alias::new("recorded_unix_ms"))
                            .big_integer()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(Alias::new("issuer"))
                            .string_len(2048)
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(Alias::new("subject"))
                            .string_len(255)
                            .not_null(),
                    )
                    .col(ColumnDef::new(Alias::new("device_uuid")).string_len(36))
                    .col(
                        ColumnDef::new(Alias::new("operation"))
                            .string_len(32)
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(Alias::new("outcome"))
                            .string_len(8)
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(Alias::new("duration_ms"))
                            .big_integer()
                            .not_null(),
                    )
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("operation_activity_actor_time")
                    .table(Alias::new("operation_activity"))
                    .col(Alias::new("issuer"))
                    .col(Alias::new("subject"))
                    .col(Alias::new("recorded_unix_ms"))
                    .col(Alias::new("activity_uuid"))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("operation_activity_time")
                    .table(Alias::new("operation_activity"))
                    .col(Alias::new("recorded_unix_ms"))
                    .col(Alias::new("activity_uuid"))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("audit_event_actor_time")
                    .table(Alias::new("audit_event"))
                    .col(Alias::new("issuer"))
                    .col(Alias::new("subject"))
                    .col(Alias::new("recorded_unix_ms"))
                    .col(Alias::new("audit_uuid"))
                    .to_owned(),
            )
            .await
    }
    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_index(
                Index::drop()
                    .name("audit_event_actor_time")
                    .table(Alias::new("audit_event"))
                    .to_owned(),
            )
            .await?;
        manager
            .drop_table(
                Table::drop()
                    .table(Alias::new("operation_activity"))
                    .to_owned(),
            )
            .await
    }
}

struct M0005;
impl MigrationName for M0005 {
    fn name(&self) -> &'static str {
        "m0005_temporary_device_lifetime"
    }
}
#[async_trait::async_trait]
impl MigrationTrait for M0005 {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("device_registration"))
                    .add_column(ColumnDef::new(Alias::new("temporary_until_ms")).big_integer())
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("device_registration"))
                    .add_column(
                        ColumnDef::new(Alias::new("temporary_connected"))
                            .boolean()
                            .not_null()
                            .default(false),
                    )
                    .to_owned(),
            )
            .await
    }
    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Migration(
            "Temporary device authority must not be downgraded without explicit retirement".into(),
        ))
    }
}

struct M0008;
impl MigrationName for M0008 {
    fn name(&self) -> &'static str {
        "m0008_grant_control_enabled"
    }
}
#[async_trait::async_trait]
impl MigrationTrait for M0008 {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("access_grant"))
                    .add_column(
                        ColumnDef::new(Alias::new("control_enabled"))
                            .boolean()
                            .not_null()
                            .default(true),
                    )
                    .to_owned(),
            )
            .await
    }
    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("access_grant"))
                    .drop_column(Alias::new("control_enabled"))
                    .to_owned(),
            )
            .await
    }
}

struct M0007;
impl MigrationName for M0007 {
    fn name(&self) -> &'static str {
        "m0007_account_guidance"
    }
}
#[async_trait::async_trait]
impl MigrationTrait for M0007 {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(
            "CREATE TABLE IF NOT EXISTS account_guidance (issuer TEXT NOT NULL, subject TEXT NOT NULL, revision INTEGER NOT NULL, payload TEXT NOT NULL, PRIMARY KEY (issuer, subject))"
        ).await?;
        Ok(())
    }
    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Migration(
            "Refusing to discard account guidance".into(),
        ))
    }
}

struct M0006;
impl MigrationName for M0006 {
    fn name(&self) -> &'static str {
        "m0006_exclusive_device_grant"
    }
}
#[async_trait::async_trait]
impl MigrationTrait for M0006 {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // Both supported backends implement partial unique indexes. Reject
        // existing ambiguous grants rather than guessing which account to keep.
        manager.get_connection().execute_unprepared(
            "CREATE UNIQUE INDEX IF NOT EXISTS access_grant_one_active_device ON access_grant (device_uuid) WHERE active = TRUE"
        ).await?;
        // Historical self-unlinks cannot release a device that is currently bound.
        manager.get_connection().execute_unprepared(
            "UPDATE access_grant SET relink_allowed = FALSE WHERE relink_allowed = TRUE AND device_uuid IN (SELECT device_uuid FROM access_grant WHERE active = TRUE)"
        ).await?;
        Ok(())
    }
    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Migration(
            "Exclusive device grants must not be downgraded".into(),
        ))
    }
}

#[derive(DeriveMigrationName)]
struct M0001;
#[async_trait::async_trait]
impl MigrationTrait for M0001 {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(Alias::new("device_registration"))
                    .col(
                        ColumnDef::new(Alias::new("device_uuid"))
                            .string_len(36)
                            .not_null()
                            .primary_key(),
                    )
                    .col(
                        ColumnDef::new(Alias::new("label_ciphertext"))
                            .binary()
                            .not_null(),
                    )
                    .col(ColumnDef::new(Alias::new("key_sha256")).binary().not_null())
                    .col(ColumnDef::new(Alias::new("csr_sha256")).binary().not_null())
                    .col(ColumnDef::new(Alias::new("status")).integer().not_null())
                    .col(
                        ColumnDef::new(Alias::new("revision"))
                            .big_integer()
                            .not_null(),
                    )
                    .col(ColumnDef::new(Alias::new("os")).integer().not_null())
                    .col(
                        ColumnDef::new(Alias::new("architecture_ciphertext"))
                            .binary()
                            .not_null(),
                    )
                    .to_owned(),
            )
            .await?;
        manager
            .create_table(
                Table::create()
                    .table(Alias::new("access_grant"))
                    .col(
                        ColumnDef::new(Alias::new("issuer"))
                            .string_len(2048)
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(Alias::new("subject"))
                            .string_len(255)
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(Alias::new("device_uuid"))
                            .string_len(36)
                            .not_null(),
                    )
                    .col(ColumnDef::new(Alias::new("active")).boolean().not_null())
                    .primary_key(
                        Index::create()
                            .col(Alias::new("issuer"))
                            .col(Alias::new("subject"))
                            .col(Alias::new("device_uuid")),
                    )
                    .foreign_key(
                        ForeignKey::create()
                            .name("fk_access_device")
                            .from(Alias::new("access_grant"), Alias::new("device_uuid"))
                            .to(Alias::new("device_registration"), Alias::new("device_uuid")),
                    )
                    .to_owned(),
            )
            .await?;
        create_audit_event_table(manager).await?;
        Ok(())
    }
    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for table in ["audit_event", "access_grant", "device_registration"] {
            manager
                .drop_table(Table::drop().table(Alias::new(table)).to_owned())
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persistence::{FieldCipher, SeaRegistry};
    use rdc_server_application::{AccessGrantRepository, DeviceRegistry, registry::RegistryStore};
    use rdc_server_domain::{DeviceUuid, EnrollmentStatus, KeyFingerprint, PrincipalRef};
    use sea_orm::{ConnectionTrait, Database, DbBackend, Statement};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn mapped<T: std::fmt::Debug>(error: T) -> String {
        format!("{error:?}")
    }

    async fn seed_legacy_registry(url: &str, root: &str, device_id: &str) -> TestResult {
        let db = Database::connect(url).await?;
        Migrator::up(&db, Some(1)).await?;
        assert!(
            !SchemaManager::new(&db)
                .has_column("access_grant", "relink_allowed")
                .await?
        );
        let cipher = FieldCipher::from_hex(root).map_err(mapped)?;
        db.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO device_registration (device_uuid,label_ciphertext,key_sha256,csr_sha256,status,revision,os,architecture_ciphertext) VALUES (?,?,?,?,?,?,?,?)",
            [
                device_id.into(),
                cipher.seal(device_id, "label", "legacy-device").map_err(mapped)?.into(),
                vec![1_u8; 32].into(),
                vec![2_u8; 32].into(),
                super::super::status_code(EnrollmentStatus::Approved).into(),
                1_i64.into(),
                2_i32.into(),
                cipher.seal(device_id, "architecture", "x86_64").map_err(mapped)?.into(),
            ],
        )).await?;
        for (issuer, active) in [("issuer-current", true), ("issuer-retired", false)] {
            db.execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "INSERT INTO access_grant (issuer,subject,device_uuid,active) VALUES (?,?,?,?)",
                [
                    issuer.into(),
                    "alice".into(),
                    device_id.into(),
                    active.into(),
                ],
            ))
            .await?;
        }
        db.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO audit_event (audit_uuid,recorded_unix_ms,issuer,subject,device_uuid,kind) VALUES (?,?,?,?,?,?)",
            [uuid::Uuid::new_v4().to_string().into(), 1_i64.into(), "operator".into(), "admin".into(), device_id.into(), "access.revoked".into()],
        )).await?;
        db.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn exclusive_migration_rejects_ambiguous_legacy_grants_without_choosing_an_account()
    -> TestResult {
        let directory = tempfile::tempdir()?;
        let url = format!(
            "sqlite://{}?mode=rwc",
            directory.path().join("registry.db").display()
        );
        let root = "a".repeat(64);
        let id = uuid::Uuid::new_v4().to_string();
        seed_legacy_registry(&url, &root, &id).await?;
        let db = Database::connect(&url).await?;
        Migrator::up(&db, Some(4)).await?;
        db.execute_unprepared("UPDATE access_grant SET active = TRUE")
            .await?;
        assert!(Migrator::up(&db, None).await.is_err());
        let count = db
            .query_one_raw(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT COUNT(*) AS n FROM access_grant WHERE active = TRUE",
            ))
            .await?
            .ok_or("missing count")?;
        assert_eq!(count.try_get::<i64>("", "n")?, 2);
        // Only an explicit operator disposition resolves legacy ambiguity.
        db.execute_unprepared(
            "UPDATE access_grant SET active = FALSE WHERE issuer = 'issuer-retired'",
        )
        .await?;
        Migrator::up(&db, None).await?;
        assert!(
            db.execute_unprepared("UPDATE access_grant SET active = TRUE")
                .await
                .is_err()
        );
        db.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn legacy_registry_upgrade_preserves_grants_without_enabling_relink() -> TestResult {
        let directory = tempfile::tempdir()?;
        let url = format!(
            "sqlite://{}?mode=rwc",
            directory.path().join("registry.db").display()
        );
        let root = "a".repeat(64);
        let device = DeviceUuid::new(uuid::Uuid::new_v4())?;
        seed_legacy_registry(&url, &root, &device.value().to_string()).await?;
        let owner = PrincipalRef::new("issuer-current".into(), "alice".into())?;
        let retired = PrincipalRef::new("issuer-retired".into(), "alice".into())?;
        let key = KeyFingerprint::new([1; 32]);
        for _ in 0..2 {
            let store = SeaRegistry::connect_with_key(&url, &root)
                .await
                .map_err(mapped)?;
            let record = store
                .get(device)
                .await
                .map_err(mapped)?
                .ok_or("missing legacy device")?;
            assert_eq!(record.registration.status(), EnrollmentStatus::Approved);
            assert_eq!(record.registration.key(), key);
            assert_eq!(record.registration.label(), "legacy-device");
            assert_eq!(record.architecture, "x86_64");
            assert!(store.permits(&owner, device).await.map_err(mapped)?);
            assert_eq!(
                store
                    .active_incarnation(&owner, device)
                    .await
                    .map_err(mapped)?,
                Some(rdc_server_domain::GrantIncarnation::LEGACY)
            );
            assert_eq!(
                store
                    .active_incarnation(&retired, device)
                    .await
                    .map_err(mapped)?,
                None
            );
            assert!(!store.permits(&retired, device).await.map_err(mapped)?);
            assert!(
                !store
                    .restore_unlinked(device, key, &retired)
                    .await
                    .map_err(mapped)?
            );
            assert_eq!(store.audit_count().await.map_err(mapped)?, 1);
            store.close().await.map_err(mapped)?;
        }
        Ok(())
    }
}

//! `SeaORM` registry/access adapter with `SQLite` default and optional `PostgreSQL`.
mod crypto;
mod entities;
mod migrations;
use crypto::FieldCipher;
use entities::{audit, device, grant};
use rdc_server_application::{
    AccessGrantRepository, DeviceRegistry, OperatingSystem, PortFuture, RegisteredDevice,
    UseCaseError, registry::RegistryStore,
};
use rdc_server_domain::{
    DeviceRegistration, DeviceUuid, EnrollmentStatus, KeyFingerprint, PrincipalRef,
};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectOptions, ConnectionTrait, Database, DatabaseConnection,
    DbBackend, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set, TransactionTrait,
    sea_query::{Expr, OnConflict},
};
use sea_orm_migration::MigratorTrait;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Derive the autonomous local API token from the single protected root.
/// The root encryption key itself must never be exposed as a bearer token.
///
/// # Errors
/// Rejects missing or invalid configured encryption keys.
pub fn local_api_token() -> Result<String, UseCaseError> {
    let root = std::env::var("RDC_ENCRYPTION_KEY").map_err(|_| UseCaseError::Unavailable)?;
    crypto::local_api_token(&root)
}

/// Persistent registry adapter. The database URL is never logged.
pub struct SeaRegistry {
    db: DatabaseConnection,
    cipher: FieldCipher,
}
impl SeaRegistry {
    /// Opens a bounded pool and applies explicit versioned migrations before use.
    ///
    /// # Errors
    /// Returns unavailable for connection/configuration/migration failures.
    pub async fn connect(url: &str) -> Result<Self, UseCaseError> {
        let root = std::env::var("RDC_ENCRYPTION_KEY").map_err(|_| UseCaseError::Unavailable)?;
        Self::connect_with_key(url, &root).await
    }

    /// Connect with one explicit 256-bit root key, useful for isolated tests.
    /// The root is never used as a service authentication credential.
    ///
    /// # Errors
    /// Rejects unconfigured or wrong keys and storage/migration failures.
    pub async fn connect_with_key(url: &str, root: &str) -> Result<Self, UseCaseError> {
        let cipher = FieldCipher::from_hex(root)?;
        let mut options = ConnectOptions::new(url);
        options
            .max_connections(4)
            .min_connections(1)
            .connect_timeout(Duration::from_secs(5))
            .acquire_timeout(Duration::from_secs(5))
            .sqlx_logging(false)
            .record_stmt_in_spans(false);
        options.map_sqlx_sqlite_opts(|options| {
            options
                .foreign_keys(true)
                .busy_timeout(Duration::from_secs(5))
                .pragma("journal_mode", "WAL")
        });
        let db = Database::connect(options)
            .await
            .map_err(|_| UseCaseError::Unavailable)?;
        if db.get_database_backend() == DbBackend::Sqlite {
            for pragma in [
                "PRAGMA journal_mode=WAL",
                "PRAGMA foreign_keys=ON",
                "PRAGMA busy_timeout=5000",
            ] {
                db.execute_unprepared(pragma)
                    .await
                    .map_err(|_| UseCaseError::Unavailable)?;
            }
        }
        migrations::Migrator::up(&db, None)
            .await
            .map_err(|_| UseCaseError::Unavailable)?;
        Ok(Self { db, cipher })
    }
    /// Closes the database pool orderly.
    ///
    /// # Errors
    /// Returns unavailable when pool shutdown fails.
    pub async fn close(self) -> Result<(), UseCaseError> {
        self.db.close().await.map_err(|_| UseCaseError::Unavailable)
    }
    /// Counts durable audit facts for scoped storage acceptance.
    ///
    /// # Errors
    /// Returns unavailable if the query fails.
    pub async fn audit_count(&self) -> Result<u64, UseCaseError> {
        use sea_orm::PaginatorTrait;
        audit::Entity::find()
            .count(&self.db)
            .await
            .map_err(|_| UseCaseError::Unavailable)
    }
}
impl DeviceRegistry for SeaRegistry {
    fn get(&self, device_uuid: DeviceUuid) -> PortFuture<'_, Option<RegisteredDevice>> {
        Box::pin(async move {
            device::Entity::find_by_id(device_uuid.value().to_string())
                .one(&self.db)
                .await
                .map_err(|_| UseCaseError::Unavailable)?
                .map(|model| decode(model, &self.cipher))
                .transpose()
        })
    }
}
impl AccessGrantRepository for SeaRegistry {
    fn granted_after<'a>(
        &'a self,
        principal: &'a PrincipalRef,
        after: Option<DeviceUuid>,
        limit: usize,
    ) -> PortFuture<'a, Vec<DeviceUuid>> {
        Box::pin(async move {
            let mut query = grant::Entity::find()
                .filter(grant::Column::Issuer.eq(principal.issuer()))
                .filter(grant::Column::Subject.eq(principal.subject()))
                .filter(grant::Column::Active.eq(true));
            if let Some(after) = after {
                query = query.filter(grant::Column::DeviceUuid.gt(after.value().to_string()));
            }
            query
                .order_by_asc(grant::Column::DeviceUuid)
                .limit(u64::try_from(limit).map_err(|_| UseCaseError::InvalidInput)?)
                .all(&self.db)
                .await
                .map_err(|_| UseCaseError::Unavailable)?
                .into_iter()
                .map(|g| parse_device(&g.device_uuid))
                .collect()
        })
    }
    fn permits<'a>(
        &'a self,
        principal: &'a PrincipalRef,
        device_uuid: DeviceUuid,
    ) -> PortFuture<'a, bool> {
        Box::pin(async move {
            Ok(grant::Entity::find_by_id((
                principal.issuer().to_owned(),
                principal.subject().to_owned(),
                device_uuid.value().to_string(),
            ))
            .one(&self.db)
            .await
            .map_err(|_| UseCaseError::Unavailable)?
            .is_some_and(|g| g.active))
        })
    }
}
impl RegistryStore for SeaRegistry {
    fn insert_pending<'a>(
        &'a self,
        record: &'a RegisteredDevice,
        csr_sha256: [u8; 32],
    ) -> PortFuture<'a, bool> {
        Box::pin(async move {
            let mut model = encode(record, &self.cipher)?;
            model.csr_sha256 = Set(csr_sha256.to_vec());
            let result = device::Entity::insert(model)
                .on_conflict(
                    OnConflict::column(device::Column::DeviceUuid)
                        .do_nothing()
                        .to_owned(),
                )
                .try_insert()
                .exec(&self.db)
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            Ok(matches!(result, sea_orm::TryInsertResult::Inserted(_)))
        })
    }
    fn csr_digest(&self, device_uuid: DeviceUuid) -> PortFuture<'_, Option<[u8; 32]>> {
        Box::pin(async move {
            device::Entity::find_by_id(device_uuid.value().to_string())
                .one(&self.db)
                .await
                .map_err(|_| UseCaseError::Unavailable)?
                .map(|m| {
                    m.csr_sha256
                        .try_into()
                        .map_err(|_| UseCaseError::Unavailable)
                })
                .transpose()
        })
    }
    fn compare_and_swap<'a>(
        &'a self,
        record: &'a RegisteredDevice,
        expected_revision: u64,
        actor: &'a PrincipalRef,
    ) -> PortFuture<'a, bool> {
        Box::pin(async move {
            let transaction = self
                .db
                .begin()
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            let result =
                device::Entity::update_many()
                    .col_expr(
                        device::Column::Status,
                        Expr::value(status_code(record.registration.status())),
                    )
                    .col_expr(
                        device::Column::Revision,
                        Expr::value(
                            i64::try_from(record.registration.revision())
                                .map_err(|_| UseCaseError::Unavailable)?,
                        ),
                    )
                    .filter(
                        device::Column::DeviceUuid.eq(record
                            .registration
                            .device_uuid()
                            .value()
                            .to_string()),
                    )
                    .filter(device::Column::Revision.eq(
                        i64::try_from(expected_revision).map_err(|_| UseCaseError::Unavailable)?,
                    ))
                    .exec(&transaction)
                    .await
                    .map_err(|_| UseCaseError::Unavailable)?;
            if result.rows_affected != 1 {
                return Ok(false);
            }
            write_audit(
                &transaction,
                actor,
                record.registration.device_uuid(),
                match record.registration.status() {
                    EnrollmentStatus::Approved => "device.approved",
                    EnrollmentStatus::Revoked => "device.revoked",
                    EnrollmentStatus::Rejected => "device.rejected",
                    EnrollmentStatus::Pending => "device.pending",
                },
            )
            .await?;
            transaction
                .commit()
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            Ok(true)
        })
    }
    fn set_grant<'a>(
        &'a self,
        actor: &'a PrincipalRef,
        principal: &'a PrincipalRef,
        device_uuid: DeviceUuid,
        active: bool,
    ) -> PortFuture<'a, ()> {
        Box::pin(async move {
            let transaction = self
                .db
                .begin()
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            let model = grant::ActiveModel {
                issuer: Set(principal.issuer().into()),
                subject: Set(principal.subject().into()),
                device_uuid: Set(device_uuid.value().to_string()),
                active: Set(active),
            };
            grant::Entity::insert(model)
                .on_conflict(
                    OnConflict::columns([
                        grant::Column::Issuer,
                        grant::Column::Subject,
                        grant::Column::DeviceUuid,
                    ])
                    .update_column(grant::Column::Active)
                    .to_owned(),
                )
                .exec_without_returning(&transaction)
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            write_audit(
                &transaction,
                actor,
                device_uuid,
                if active {
                    "access.granted"
                } else {
                    "access.revoked"
                },
            )
            .await?;
            transaction
                .commit()
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            Ok(())
        })
    }
}
fn parse_device(value: &str) -> Result<DeviceUuid, UseCaseError> {
    value
        .parse()
        .ok()
        .and_then(|v| DeviceUuid::new(v).ok())
        .ok_or(UseCaseError::Unavailable)
}
fn decode(model: device::Model, cipher: &FieldCipher) -> Result<RegisteredDevice, UseCaseError> {
    let label = cipher.open(&model.device_uuid, "label", &model.label_ciphertext)?;
    let architecture = cipher.open(
        &model.device_uuid,
        "architecture",
        &model.architecture_ciphertext,
    )?;
    let key = KeyFingerprint::new(
        model
            .key_sha256
            .try_into()
            .map_err(|_| UseCaseError::Unavailable)?,
    );
    let mut registration =
        DeviceRegistration::pending(parse_device(&model.device_uuid)?, label, key)
            .map_err(|_| UseCaseError::Unavailable)?;
    match model.status {
        0 => {}
        1 => registration
            .approve(key)
            .map_err(|_| UseCaseError::Unavailable)?,
        2 => registration
            .reject()
            .map_err(|_| UseCaseError::Unavailable)?,
        3 => {
            registration
                .approve(key)
                .map_err(|_| UseCaseError::Unavailable)?;
            registration
                .revoke()
                .map_err(|_| UseCaseError::Unavailable)?;
        }
        _ => return Err(UseCaseError::Unavailable),
    }
    if i64::try_from(registration.revision()).ok() != Some(model.revision) {
        return Err(UseCaseError::Unavailable);
    }
    Ok(RegisteredDevice {
        registration,
        os: match model.os {
            1 => OperatingSystem::Windows,
            2 => OperatingSystem::Linux,
            _ => OperatingSystem::Unknown,
        },
        architecture,
    })
}
fn status_code(status: EnrollmentStatus) -> i32 {
    match status {
        EnrollmentStatus::Pending => 0,
        EnrollmentStatus::Approved => 1,
        EnrollmentStatus::Rejected => 2,
        EnrollmentStatus::Revoked => 3,
    }
}
fn encode(
    record: &RegisteredDevice,
    cipher: &FieldCipher,
) -> Result<device::ActiveModel, UseCaseError> {
    let id = record.registration.device_uuid().value().to_string();
    Ok(device::ActiveModel {
        device_uuid: Set(record.registration.device_uuid().value().to_string()),
        label_ciphertext: Set(cipher.seal(&id, "label", record.registration.label())?),
        architecture_ciphertext: Set(cipher.seal(&id, "architecture", &record.architecture)?),
        key_sha256: Set(record.registration.key().bytes().to_vec()),
        csr_sha256: Set(Vec::new()),
        status: Set(status_code(record.registration.status())),
        revision: Set(
            i64::try_from(record.registration.revision()).map_err(|_| UseCaseError::Unavailable)?
        ),
        os: Set(match record.os {
            OperatingSystem::Windows => 1,
            OperatingSystem::Linux => 2,
            OperatingSystem::Unknown => 0,
        }),
    })
}
async fn write_audit<C: ConnectionTrait>(
    connection: &C,
    actor: &PrincipalRef,
    device_uuid: DeviceUuid,
    kind: &str,
) -> Result<(), UseCaseError> {
    audit::ActiveModel {
        audit_uuid: Set(uuid::Uuid::new_v4().to_string()),
        recorded_unix_ms: Set(i64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| UseCaseError::Unavailable)?
                .as_millis(),
        )
        .map_err(|_| UseCaseError::Unavailable)?),
        issuer: Set(actor.issuer().into()),
        subject: Set(actor.subject().into()),
        device_uuid: Set(device_uuid.value().to_string()),
        kind: Set(kind.into()),
    }
    .insert(connection)
    .await
    .map_err(|_| UseCaseError::Unavailable)?;
    Ok(())
}

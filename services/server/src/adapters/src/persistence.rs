//! `SeaORM` registry/access adapter with `SQLite` default and optional `PostgreSQL`.
mod activity;
mod crypto;
mod device_metadata_migration;
mod entities;
mod guidance;
mod migrations;
mod temporary;
mod terminal_limit_migration;
use crypto::FieldCipher;
use entities::{audit, device, grant};
use rdc_server_application::{
    AccessGrantRepository, DeviceRegistry, OperatingSystem, PortFuture, RegisteredDevice,
    UseCaseError, registry::RegistryStore,
};
use rdc_server_domain::{
    DeviceRegistration, DeviceUuid, EnrollmentStatus, GrantIncarnation, KeyFingerprint,
    PrincipalRef,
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
    activity_writer: tokio::sync::Mutex<()>,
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
        Ok(Self {
            db,
            cipher,
            activity_writer: tokio::sync::Mutex::new(()),
        })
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
    fn client_metadata(
        &self,
        device_uuid: DeviceUuid,
    ) -> PortFuture<'_, (Option<String>, Option<String>)> {
        Box::pin(async move {
            let row = device::Entity::find_by_id(device_uuid.value().to_string())
                .filter(temporary::visible()?)
                .one(&self.db)
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            Ok(row.map_or((None, None), |row| {
                (row.client_version, row.release_channel)
            }))
        })
    }

    fn record_client_version<'a>(
        &'a self,
        device_uuid: DeviceUuid,
        version: &'a str,
        channel: &'a str,
    ) -> PortFuture<'a, ()> {
        Box::pin(async move {
            if version.is_empty() || version.len() > 64 || version.chars().any(char::is_control) {
                return Err(UseCaseError::InvalidInput);
            }
            if !matches!(channel, "" | "stable" | "nightly") {
                return Err(UseCaseError::InvalidInput);
            }
            let changed = device::Entity::update_many()
                .col_expr(device::Column::ClientVersion, Expr::value(version))
                .col_expr(
                    device::Column::ReleaseChannel,
                    Expr::value(if channel.is_empty() {
                        None
                    } else {
                        Some(channel)
                    }),
                )
                .filter(device::Column::DeviceUuid.eq(device_uuid.value().to_string()))
                .filter(temporary::visible()?)
                .exec(&self.db)
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            if changed.rows_affected == 0 {
                return Err(UseCaseError::NotFound);
            }
            Ok(())
        })
    }
    fn terminal_limit(&self, device_uuid: DeviceUuid) -> PortFuture<'_, Option<u8>> {
        Box::pin(async move {
            let record = device::Entity::find_by_id(device_uuid.value().to_string())
                .filter(temporary::visible()?)
                .one(&self.db)
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            record
                .map(|item| {
                    u8::try_from(item.terminal_limit).map_err(|_| UseCaseError::Unavailable)
                })
                .transpose()
        })
    }

    fn set_terminal_limit(&self, device_uuid: DeviceUuid, limit: u8) -> PortFuture<'_, ()> {
        Box::pin(async move {
            if !(1..=10).contains(&limit) {
                return Err(UseCaseError::InvalidInput);
            }
            let updated = device::Entity::update_many()
                .col_expr(device::Column::TerminalLimit, Expr::value(i32::from(limit)))
                .filter(device::Column::DeviceUuid.eq(device_uuid.value().to_string()))
                .filter(temporary::visible()?)
                .exec(&self.db)
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            if updated.rows_affected == 0 {
                return Err(UseCaseError::NotFound);
            }
            Ok(())
        })
    }

    fn get(&self, device_uuid: DeviceUuid) -> PortFuture<'_, Option<RegisteredDevice>> {
        Box::pin(async move {
            device::Entity::find_by_id(device_uuid.value().to_string())
                .filter(temporary::visible()?)
                .one(&self.db)
                .await
                .map_err(|_| UseCaseError::Unavailable)?
                .map(|model| decode(model, &self.cipher))
                .transpose()
        })
    }

    fn claim_temporary(&self, device: DeviceUuid, now_ms: u64) -> PortFuture<'_, bool> {
        Box::pin(self.update_temporary_lease(device, now_ms, false))
    }

    fn renew_temporary(&self, device: DeviceUuid, now_ms: u64) -> PortFuture<'_, bool> {
        Box::pin(self.update_temporary_lease(device, now_ms, true))
    }

    fn retire_temporary(&self, device: DeviceUuid) -> PortFuture<'_, ()> {
        Box::pin(self.retire_temporary_device(device))
    }
}
impl AccessGrantRepository for SeaRegistry {
    fn alias<'a>(
        &'a self,
        principal: &'a PrincipalRef,
        device: DeviceUuid,
    ) -> PortFuture<'a, Option<String>> {
        Box::pin(async move {
            Ok(grant::Entity::find()
                .filter(grant::Column::Issuer.eq(principal.issuer()))
                .filter(grant::Column::Subject.eq(principal.subject()))
                .filter(grant::Column::DeviceUuid.eq(device.value().to_string()))
                .filter(grant::Column::Active.eq(true))
                .one(&self.db)
                .await
                .map_err(|_| UseCaseError::Unavailable)?
                .and_then(|row| row.alias))
        })
    }

    fn set_alias<'a>(
        &'a self,
        principal: &'a PrincipalRef,
        device: DeviceUuid,
        alias: &'a str,
    ) -> PortFuture<'a, ()> {
        Box::pin(async move {
            let alias = alias.trim();
            if alias.is_empty() || alias.len() > 128 || alias.chars().any(char::is_control) {
                return Err(UseCaseError::InvalidInput);
            }
            let result = grant::Entity::update_many()
                .col_expr(grant::Column::Alias, Expr::value(alias))
                .col_expr(grant::Column::AliasKey, Expr::value(alias.to_lowercase()))
                .filter(grant::Column::Issuer.eq(principal.issuer()))
                .filter(grant::Column::Subject.eq(principal.subject()))
                .filter(grant::Column::DeviceUuid.eq(device.value().to_string()))
                .filter(grant::Column::Active.eq(true))
                .exec(&self.db)
                .await;
            match result {
                Ok(updated) if updated.rows_affected > 0 => Ok(()),
                Ok(_) => Err(UseCaseError::NotFound),
                Err(error)
                    if matches!(
                        error.sql_err(),
                        Some(sea_orm::SqlErr::UniqueConstraintViolation(_))
                    ) =>
                {
                    Err(UseCaseError::InvalidInput)
                }
                Err(_) => Err(UseCaseError::Unavailable),
            }
        })
    }
    fn count_granted<'a>(&'a self, principal: &'a PrincipalRef) -> PortFuture<'a, u64> {
        use sea_orm::PaginatorTrait;
        Box::pin(async move {
            grant::Entity::find()
                .filter(grant::Column::Issuer.eq(principal.issuer()))
                .filter(grant::Column::Subject.eq(principal.subject()))
                .filter(grant::Column::Active.eq(true))
                .filter(grant::Column::DeviceUuid.in_subquery(temporary::visible_ids()?))
                .count(&self.db)
                .await
                .map_err(|_| UseCaseError::Unavailable)
        })
    }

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
                .filter(grant::Column::Active.eq(true))
                .filter(grant::Column::DeviceUuid.in_subquery(temporary::visible_ids()?));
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
        Box::pin(async move { Ok(self.control_state(principal, device_uuid).await?.is_some()) })
    }

    fn set_control<'a>(
        &'a self,
        principal: &'a PrincipalRef,
        device: DeviceUuid,
        enabled: bool,
    ) -> PortFuture<'a, ()> {
        Box::pin(async move {
            let tx = self
                .db
                .begin()
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            let changed = grant::Entity::update_many()
                .col_expr(grant::Column::ControlEnabled, Expr::value(enabled))
                .col_expr(
                    grant::Column::Incarnation,
                    Expr::value(uuid::Uuid::new_v4().to_string()),
                )
                .filter(grant::Column::Issuer.eq(principal.issuer()))
                .filter(grant::Column::Subject.eq(principal.subject()))
                .filter(grant::Column::DeviceUuid.eq(device.value().to_string()))
                .filter(grant::Column::DeviceUuid.in_subquery(temporary::visible_ids()?))
                .filter(grant::Column::Active.eq(true))
                .filter(grant::Column::ControlEnabled.ne(enabled))
                .exec(&tx)
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            if changed.rows_affected == 0 {
                tx.rollback().await.map_err(|_| UseCaseError::Unavailable)?;
                return match self.control_state(principal, device).await? {
                    Some(current) if current == enabled => Ok(()),
                    Some(_) => Err(UseCaseError::Unavailable),
                    None => Err(UseCaseError::NotFound),
                };
            }
            let action = if enabled {
                "control.enabled"
            } else {
                "control.disabled"
            };
            write_audit(&tx, principal, device, action).await?;
            tx.commit().await.map_err(|_| UseCaseError::Unavailable)
        })
    }

    fn control_state<'a>(
        &'a self,
        principal: &'a PrincipalRef,
        device_uuid: DeviceUuid,
    ) -> PortFuture<'a, Option<bool>> {
        Box::pin(async move {
            Ok(grant::Entity::find_by_id((
                principal.issuer().to_owned(),
                principal.subject().to_owned(),
                device_uuid.value().to_string(),
            ))
            .filter(grant::Column::DeviceUuid.in_subquery(temporary::visible_ids()?))
            .one(&self.db)
            .await
            .map_err(|_| UseCaseError::Unavailable)?
            .filter(|g| g.active)
            .map(|g| g.control_enabled))
        })
    }

    fn active_incarnation<'a>(
        &'a self,
        principal: &'a PrincipalRef,
        device_uuid: DeviceUuid,
    ) -> PortFuture<'a, Option<GrantIncarnation>> {
        Box::pin(async move {
            let grant = grant::Entity::find_by_id((
                principal.issuer().to_owned(),
                principal.subject().to_owned(),
                device_uuid.value().to_string(),
            ))
            .filter(grant::Column::DeviceUuid.in_subquery(temporary::visible_ids()?))
            .one(&self.db)
            .await
            .map_err(|_| UseCaseError::Unavailable)?;
            grant
                .filter(|g| g.active && g.control_enabled)
                .map(|g| {
                    uuid::Uuid::parse_str(&g.incarnation)
                        .map(GrantIncarnation::new)
                        .map_err(|_| UseCaseError::Unavailable)
                })
                .transpose()
        })
    }
}
impl RegistryStore for SeaRegistry {
    fn insert_pending<'a>(
        &'a self,
        record: &'a RegisteredDevice,
        csr_sha256: [u8; 32],
    ) -> PortFuture<'a, bool> {
        Box::pin(
            async move { insert_registration(&self.db, record, &self.cipher, csr_sha256).await },
        )
    }
    fn insert_paired<'a>(
        &'a self,
        record: &'a RegisteredDevice,
        csr_sha256: [u8; 32],
        principal: &'a PrincipalRef,
    ) -> PortFuture<'a, bool> {
        Box::pin(async move {
            if record.registration.status() != EnrollmentStatus::Approved {
                return Err(UseCaseError::InvalidInput);
            }
            let transaction = self
                .db
                .begin()
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            if !insert_registration(&transaction, record, &self.cipher, csr_sha256).await? {
                return Ok(false);
            }
            let device_uuid = record.registration.device_uuid();
            grant_model(principal, device_uuid, true)
                .insert(&transaction)
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            write_audit(&transaction, principal, device_uuid, "device.approved").await?;
            write_audit(&transaction, principal, device_uuid, "access.granted").await?;
            transaction
                .commit()
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            Ok(true)
        })
    }
    fn restore_unlinked<'a>(
        &'a self,
        device_uuid: DeviceUuid,
        key: KeyFingerprint,
        principal: &'a PrincipalRef,
    ) -> PortFuture<'a, bool> {
        Box::pin(async move {
            let transaction = self
                .db
                .begin()
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            let approved = status_code(EnrollmentStatus::Approved);
            let current = device::Entity::update_many()
                .col_expr(device::Column::Status, Expr::value(approved))
                .filter(device::Column::DeviceUuid.eq(device_uuid.value().to_string()))
                .filter(device::Column::Status.eq(approved))
                .filter(device::Column::KeySha256.eq(key.bytes().to_vec()))
                .filter(device::Column::TemporaryUntilMs.is_null())
                .exec(&transaction)
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            if current.rows_affected != 1 || !released(&transaction, device_uuid).await? {
                return Ok(false);
            }
            upsert_grant(&transaction, principal, device_uuid, true).await?;
            clear_release_markers(&transaction, device_uuid).await?;
            write_audit(&transaction, principal, device_uuid, "access.relinked").await?;
            transaction
                .commit()
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            Ok(true)
        })
    }

    fn relink_available(&self, device_uuid: DeviceUuid) -> PortFuture<'_, bool> {
        Box::pin(released(&self.db, device_uuid))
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
                    EnrollmentStatus::Approved if expected_revision == 0 => "device.approved",
                    EnrollmentStatus::Approved => "device.resumed",
                    EnrollmentStatus::Suspended => "device.suspended",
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
    fn unlink_grant<'a>(
        &'a self,
        principal: &'a PrincipalRef,
        device_uuid: DeviceUuid,
    ) -> PortFuture<'a, bool> {
        Box::pin(async move {
            let transaction = self
                .db
                .begin()
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            if !unlink_active_grant(&transaction, principal, device_uuid).await? {
                return Ok(false);
            }
            transaction
                .commit()
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            Ok(true)
        })
    }

    fn unlink_all_grants<'a>(&'a self, principal: &'a PrincipalRef) -> PortFuture<'a, ()> {
        Box::pin(async move {
            let transaction = self
                .db
                .begin()
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            let active = grant::Entity::find()
                .filter(grant::Column::Issuer.eq(principal.issuer()))
                .filter(grant::Column::Subject.eq(principal.subject()))
                .filter(grant::Column::Active.eq(true))
                .order_by_asc(grant::Column::DeviceUuid)
                .limit(1001)
                .all(&transaction)
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            if active.len() > 1000 {
                return Err(UseCaseError::InvalidInput);
            }
            for grant in active {
                let device_uuid = parse_device(&grant.device_uuid)?;
                if !unlink_active_grant(&transaction, principal, device_uuid).await? {
                    return Err(UseCaseError::Unavailable);
                }
            }
            transaction
                .commit()
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            Ok(())
        })
    }
    fn set_grant<'a>(
        &'a self,
        actor: &'a PrincipalRef,
        principal: &'a PrincipalRef,
        device_uuid: DeviceUuid,
        active: bool,
    ) -> PortFuture<'a, bool> {
        Box::pin(async move {
            let transaction = self
                .db
                .begin()
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            // Serialize binding decisions on the device row. The partial unique
            // index also prevents a second active grant through other writers.
            let locked = device::Entity::update_many()
                .col_expr(device::Column::Status, Expr::col(device::Column::Status))
                .filter(device::Column::DeviceUuid.eq(device_uuid.value().to_string()))
                .exec(&transaction)
                .await
                .map_err(|_| UseCaseError::Unavailable)?;
            if locked.rows_affected != 1 {
                return Ok(false);
            }
            if active && active_grant_for_other(&transaction, principal, device_uuid).await? {
                return Ok(false);
            }
            upsert_grant(&transaction, principal, device_uuid, active).await?;
            // Activation consumes any previous release. Revocation of the
            // selected grant clears its own marker without releasing the device.
            if active {
                clear_release_markers(&transaction, device_uuid).await?;
            }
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
            Ok(true)
        })
    }
}
async fn released<C: ConnectionTrait>(
    connection: &C,
    device_uuid: DeviceUuid,
) -> Result<bool, UseCaseError> {
    let grants = || {
        grant::Entity::find().filter(grant::Column::DeviceUuid.eq(device_uuid.value().to_string()))
    };
    if grants()
        .filter(grant::Column::Active.eq(true))
        .one(connection)
        .await
        .map_err(|_| UseCaseError::Unavailable)?
        .is_some()
    {
        return Ok(false);
    }
    Ok(grants()
        .filter(grant::Column::RelinkAllowed.eq(true))
        .one(connection)
        .await
        .map_err(|_| UseCaseError::Unavailable)?
        .is_some())
}

async fn active_grant_for_other<C: ConnectionTrait>(
    connection: &C,
    principal: &PrincipalRef,
    device_uuid: DeviceUuid,
) -> Result<bool, UseCaseError> {
    let current = grant::Entity::find()
        .filter(grant::Column::DeviceUuid.eq(device_uuid.value().to_string()))
        .filter(grant::Column::Active.eq(true))
        .one(connection)
        .await
        .map_err(|_| UseCaseError::Unavailable)?;
    Ok(current.is_some_and(|grant| {
        grant.issuer != principal.issuer() || grant.subject != principal.subject()
    }))
}

async fn clear_release_markers<C: ConnectionTrait>(
    connection: &C,
    device_uuid: DeviceUuid,
) -> Result<(), UseCaseError> {
    grant::Entity::update_many()
        .col_expr(grant::Column::RelinkAllowed, Expr::value(false))
        .filter(grant::Column::DeviceUuid.eq(device_uuid.value().to_string()))
        .filter(grant::Column::RelinkAllowed.eq(true))
        .exec(connection)
        .await
        .map_err(|_| UseCaseError::Unavailable)?;
    Ok(())
}

async fn upsert_grant<C: ConnectionTrait>(
    connection: &C,
    principal: &PrincipalRef,
    device_uuid: DeviceUuid,
    active: bool,
) -> Result<(), UseCaseError> {
    grant::Entity::insert(grant_model(principal, device_uuid, active))
        .on_conflict(
            OnConflict::columns([
                grant::Column::Issuer,
                grant::Column::Subject,
                grant::Column::DeviceUuid,
            ])
            .update_column(grant::Column::Active)
            .update_column(grant::Column::RelinkAllowed)
            .update_column(grant::Column::Incarnation)
            .to_owned(),
        )
        .exec_without_returning(connection)
        .await
        .map_err(|_| UseCaseError::Unavailable)?;
    Ok(())
}

fn grant_model(
    principal: &PrincipalRef,
    device_uuid: DeviceUuid,
    active: bool,
) -> grant::ActiveModel {
    grant::ActiveModel {
        issuer: Set(principal.issuer().into()),
        subject: Set(principal.subject().into()),
        device_uuid: Set(device_uuid.value().to_string()),
        active: Set(active),
        control_enabled: Set(true),
        alias: Set(None),
        alias_key: Set(None),
        relink_allowed: Set(false),
        incarnation: Set(uuid::Uuid::new_v4().to_string()),
    }
}
async fn insert_registration<C: ConnectionTrait>(
    connection: &C,
    record: &RegisteredDevice,
    cipher: &FieldCipher,
    csr_sha256: [u8; 32],
) -> Result<bool, UseCaseError> {
    let mut model = encode(record, cipher)?;
    model.csr_sha256 = Set(csr_sha256.to_vec());
    let result = device::Entity::insert(model)
        .on_conflict(
            OnConflict::column(device::Column::DeviceUuid)
                .do_nothing()
                .to_owned(),
        )
        .try_insert()
        .exec(connection)
        .await
        .map_err(|_| UseCaseError::Unavailable)?;
    Ok(matches!(result, sea_orm::TryInsertResult::Inserted(_)))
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
    let status = match model.status {
        0 => EnrollmentStatus::Pending,
        1 => EnrollmentStatus::Approved,
        2 => EnrollmentStatus::Rejected,
        3 => EnrollmentStatus::Revoked,
        4 => EnrollmentStatus::Suspended,
        _ => return Err(UseCaseError::Unavailable),
    };
    let restore = if model.temporary_until_ms.is_some() {
        DeviceRegistration::restore_temporary
    } else {
        DeviceRegistration::restore
    };
    let registration = restore(
        parse_device(&model.device_uuid)?,
        label,
        key,
        status,
        u64::try_from(model.revision).map_err(|_| UseCaseError::Unavailable)?,
    )
    .map_err(|_| UseCaseError::Unavailable)?;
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
        EnrollmentStatus::Suspended => 4,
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
        temporary_until_ms: Set(temporary::initial_deadline(
            record.registration.is_temporary(),
        )?),
        temporary_connected: Set(false),
        terminal_limit: Set(4),
        client_version: Set(None),
        release_channel: Set(None),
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

async fn unlink_active_grant<C: ConnectionTrait>(
    connection: &C,
    principal: &PrincipalRef,
    device_uuid: DeviceUuid,
) -> Result<bool, UseCaseError> {
    let changed = grant::Entity::update_many()
        .col_expr(grant::Column::Active, Expr::value(false))
        .col_expr(grant::Column::RelinkAllowed, Expr::value(true))
        .col_expr(grant::Column::Alias, Expr::value(Option::<String>::None))
        .col_expr(grant::Column::AliasKey, Expr::value(Option::<String>::None))
        .col_expr(
            grant::Column::Incarnation,
            Expr::value(uuid::Uuid::new_v4().to_string()),
        )
        .filter(grant::Column::Issuer.eq(principal.issuer()))
        .filter(grant::Column::Subject.eq(principal.subject()))
        .filter(grant::Column::DeviceUuid.eq(device_uuid.value().to_string()))
        .filter(grant::Column::Active.eq(true))
        .exec(connection)
        .await
        .map_err(|_| UseCaseError::Unavailable)?;
    if changed.rows_affected != 1 {
        return Ok(false);
    }
    write_audit(connection, principal, device_uuid, "access.unlinked").await?;
    Ok(true)
}

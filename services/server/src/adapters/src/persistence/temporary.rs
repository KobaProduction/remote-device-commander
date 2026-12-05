//! One-session registry leases. Permanent registrations never enter this lifecycle.
use super::{SeaRegistry, device, grant, status_code, write_audit};
use rdc_server_application::UseCaseError;
use rdc_server_domain::{DeviceUuid, EnrollmentStatus, PrincipalRef};
use sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QuerySelect, QueryTrait, TransactionTrait,
    sea_query::{Expr, ExprTrait, SelectStatement},
};
use std::time::{SystemTime, UNIX_EPOCH};

const LEASE_MS: i64 = 60_000;

fn now_ms() -> Result<i64, UseCaseError> {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| UseCaseError::Unavailable)?
            .as_millis(),
    )
    .map_err(|_| UseCaseError::Unavailable)
}

pub(super) fn initial_deadline(temporary: bool) -> Result<Option<i64>, UseCaseError> {
    if !temporary {
        return Ok(None);
    }
    Ok(Some(
        now_ms()?
            .checked_add(LEASE_MS)
            .ok_or(UseCaseError::Unavailable)?,
    ))
}

pub(super) fn visible() -> Result<Condition, UseCaseError> {
    Ok(Condition::any()
        .add(device::Column::TemporaryUntilMs.is_null())
        .add(
            Condition::all()
                .add(device::Column::TemporaryUntilMs.gt(now_ms()?))
                .add(device::Column::Status.eq(status_code(EnrollmentStatus::Approved))),
        ))
}

pub(super) fn visible_ids() -> Result<SelectStatement, UseCaseError> {
    Ok(device::Entity::find()
        .select_only()
        .column(device::Column::DeviceUuid)
        .filter(visible()?)
        .into_query())
}

impl SeaRegistry {
    pub(super) async fn update_temporary_lease(
        &self,
        device_uuid: DeviceUuid,
        now: u64,
        already_connected: bool,
    ) -> Result<bool, UseCaseError> {
        let now = i64::try_from(now).map_err(|_| UseCaseError::Unavailable)?;
        let deadline = now.checked_add(LEASE_MS).ok_or(UseCaseError::Unavailable)?;
        let updated = device::Entity::update_many()
            .col_expr(device::Column::TemporaryConnected, Expr::value(true))
            .col_expr(device::Column::TemporaryUntilMs, Expr::value(deadline))
            .filter(device::Column::DeviceUuid.eq(device_uuid.value().to_string()))
            .filter(device::Column::TemporaryConnected.eq(already_connected))
            .filter(device::Column::TemporaryUntilMs.gt(now))
            .filter(device::Column::Status.eq(status_code(EnrollmentStatus::Approved)))
            .exec(&self.db)
            .await
            .map_err(|_| UseCaseError::Unavailable)?;
        Ok(updated.rows_affected == 1)
    }

    pub(super) async fn retire_temporary_device(
        &self,
        device_uuid: DeviceUuid,
    ) -> Result<(), UseCaseError> {
        if device::Entity::find_by_id(device_uuid.value().to_string())
            .filter(device::Column::TemporaryUntilMs.is_not_null())
            .one(&self.db)
            .await
            .map_err(|_| UseCaseError::Unavailable)?
            .is_none()
        {
            return Ok(());
        }
        self.retire_selected(Some(device_uuid)).await
    }

    /// Retire old temporary authority before this server starts accepting clients.
    /// Call only from the single serving runtime, never from an admin CLI.
    ///
    /// # Errors
    /// Fails closed if persistent state cannot be retired.
    pub async fn retire_all_temporary(&self) -> Result<(), UseCaseError> {
        self.retire_selected(None).await
    }

    async fn retire_selected(&self, selected: Option<DeviceUuid>) -> Result<(), UseCaseError> {
        let mut scope = Condition::all().add(device::Column::TemporaryUntilMs.is_not_null());
        if let Some(device_uuid) = selected {
            scope = scope.add(device::Column::DeviceUuid.eq(device_uuid.value().to_string()));
        }
        let transaction = self
            .db
            .begin()
            .await
            .map_err(|_| UseCaseError::Unavailable)?;
        let changed = device::Entity::update_many()
            .col_expr(device::Column::TemporaryUntilMs, Expr::value(0_i64))
            .col_expr(
                device::Column::Status,
                Expr::value(status_code(EnrollmentStatus::Revoked)),
            )
            .col_expr(
                device::Column::Revision,
                Expr::col(device::Column::Revision).add(1_i64),
            )
            .filter(scope.clone())
            .filter(device::Column::TemporaryUntilMs.gt(0))
            .exec(&transaction)
            .await
            .map_err(|_| UseCaseError::Unavailable)?;
        // Retain a revoked tombstone and independent audit; never revive the UUID.
        let retired = device::Entity::find()
            .select_only()
            .column(device::Column::DeviceUuid)
            .filter(scope)
            .filter(device::Column::TemporaryUntilMs.eq(0))
            .into_query();
        grant::Entity::delete_many()
            .filter(grant::Column::DeviceUuid.in_subquery(retired))
            .exec(&transaction)
            .await
            .map_err(|_| UseCaseError::Unavailable)?;
        if let Some(device_uuid) = selected
            && changed.rows_affected == 1
        {
            let actor = PrincipalRef::new("rdc-system".into(), "temporary-lifecycle".into())
                .map_err(|_| UseCaseError::Unavailable)?;
            write_audit(&transaction, &actor, device_uuid, "device.temporary.ended").await?;
        }
        transaction
            .commit()
            .await
            .map_err(|_| UseCaseError::Unavailable)
    }
}

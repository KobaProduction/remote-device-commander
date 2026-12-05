//! Durable bounded operation summaries, separate from immutable lifecycle audit.
use super::{
    SeaRegistry,
    entities::{activity, audit},
    parse_device,
};
use rdc_server_application::{
    PortFuture, UseCaseError,
    activity::{
        ACCOUNT_LIMIT, ActivityRepository, GLOBAL_LIMIT, HISTORY_LIMIT, HistoryEvent, HistoryItem,
        LifecycleKind, OperationKind, OperationOutcome, OperationRecord,
    },
};
use rdc_server_domain::PrincipalRef;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder,
    QuerySelect, Select, Set, TransactionTrait,
    sea_query::{Order, Query},
};
use std::time::{SystemTime, UNIX_EPOCH};

fn unavailable<T>(_: T) -> UseCaseError {
    UseCaseError::Unavailable
}

fn unix_ms() -> Result<i64, UseCaseError> {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(unavailable)?
            .as_millis(),
    )
    .map_err(unavailable)
}

fn actor_operations(actor: &PrincipalRef) -> Select<activity::Entity> {
    activity::Entity::find()
        .filter(activity::Column::Issuer.eq(actor.issuer()))
        .filter(activity::Column::Subject.eq(actor.subject()))
}

async fn prune<C: ConnectionTrait>(
    transaction: &C,
    actor: Option<&PrincipalRef>,
    retain: u64,
) -> Result<(), UseCaseError> {
    let mut excess = Query::select();
    excess
        .column(activity::Column::ActivityUuid)
        .from(activity::Entity)
        .order_by(activity::Column::RecordedUnixMs, Order::Desc)
        .order_by(activity::Column::ActivityUuid, Order::Desc)
        .offset(retain)
        .limit(GLOBAL_LIMIT + 1);
    if let Some(actor) = actor {
        excess
            .and_where(activity::Column::Issuer.eq(actor.issuer()))
            .and_where(activity::Column::Subject.eq(actor.subject()));
    }
    activity::Entity::delete_many()
        .filter(activity::Column::ActivityUuid.in_subquery(excess))
        .exec(transaction)
        .await
        .map_err(unavailable)?;
    Ok(())
}

fn operation_item(row: activity::Model) -> Result<HistoryItem, UseCaseError> {
    Ok(HistoryItem {
        id: row.activity_uuid,
        recorded_unix_ms: u64::try_from(row.recorded_unix_ms).map_err(unavailable)?,
        device_uuid: row.device_uuid.as_deref().map(parse_device).transpose()?,
        event: HistoryEvent::Operation {
            operation: OperationKind::parse(&row.operation).ok_or(UseCaseError::Unavailable)?,
            outcome: OperationOutcome::parse(&row.outcome).ok_or(UseCaseError::Unavailable)?,
            duration_ms: u64::try_from(row.duration_ms).map_err(unavailable)?,
        },
    })
}

fn audit_item(row: audit::Model) -> Result<HistoryItem, UseCaseError> {
    Ok(HistoryItem {
        id: row.audit_uuid,
        recorded_unix_ms: u64::try_from(row.recorded_unix_ms).map_err(unavailable)?,
        device_uuid: Some(parse_device(&row.device_uuid)?),
        event: HistoryEvent::Lifecycle(
            LifecycleKind::parse(&row.kind).ok_or(UseCaseError::Unavailable)?,
        ),
    })
}

impl ActivityRepository for SeaRegistry {
    fn append<'a>(
        &'a self,
        actor: &'a PrincipalRef,
        record: OperationRecord,
    ) -> PortFuture<'a, ()> {
        Box::pin(async move {
            let _writer = self.activity_writer.lock().await;
            let tx = self.db.begin().await.map_err(unavailable)?;
            activity::ActiveModel {
                activity_uuid: Set(uuid::Uuid::new_v4().to_string()),
                recorded_unix_ms: Set(unix_ms()?),
                issuer: Set(actor.issuer().to_owned()),
                subject: Set(actor.subject().to_owned()),
                device_uuid: Set(record.device_uuid.map(|device| device.value().to_string())),
                operation: Set(record.operation.key().to_owned()),
                outcome: Set(record.outcome.key().to_owned()),
                duration_ms: Set(i64::try_from(record.duration_ms).map_err(unavailable)?),
            }
            .insert(&tx)
            .await
            .map_err(unavailable)?;
            prune(&tx, Some(actor), ACCOUNT_LIMIT).await?;
            prune(&tx, None, GLOBAL_LIMIT).await?;
            tx.commit().await.map_err(unavailable)
        })
    }

    fn recent<'a>(&'a self, actor: &'a PrincipalRef) -> PortFuture<'a, Vec<HistoryItem>> {
        Box::pin(async move {
            let mut items = actor_operations(actor)
                .order_by_desc(activity::Column::RecordedUnixMs)
                .order_by_desc(activity::Column::ActivityUuid)
                .limit(HISTORY_LIMIT)
                .all(&self.db)
                .await
                .map_err(unavailable)?
                .into_iter()
                .map(operation_item)
                .collect::<Result<Vec<_>, _>>()?;
            let audits = audit::Entity::find()
                .filter(audit::Column::Issuer.eq(actor.issuer()))
                .filter(audit::Column::Subject.eq(actor.subject()))
                .order_by_desc(audit::Column::RecordedUnixMs)
                .order_by_desc(audit::Column::AuditUuid)
                .limit(HISTORY_LIMIT)
                .all(&self.db)
                .await
                .map_err(unavailable)?;
            for row in audits {
                items.push(audit_item(row)?);
            }
            items.sort_unstable_by(|a, b| {
                b.recorded_unix_ms
                    .cmp(&a.recorded_unix_ms)
                    .then_with(|| b.id.cmp(&a.id))
            });
            items.truncate(usize::try_from(HISTORY_LIMIT).map_err(unavailable)?);
            Ok(items)
        })
    }
}

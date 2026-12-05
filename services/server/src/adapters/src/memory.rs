//! Deterministic in-memory ports for tests and explicit ephemeral local serving.
use rdc_server_application::{
    AccessGrantRepository, ConnectionDirectory, ConnectionProjection, DeviceRegistry, PortFuture,
    RegisteredDevice, UseCaseError,
};
use rdc_server_domain::{AccessGrant, DeviceUuid, PrincipalRef};
use std::{collections::BTreeMap, sync::RwLock};

/// Ephemeral registry/access/projection storage; restart discards it.
#[derive(Default)]
pub struct MemoryStore {
    records: RwLock<BTreeMap<DeviceUuid, RegisteredDevice>>,
    grants: RwLock<Vec<AccessGrant>>,
    connections: RwLock<BTreeMap<DeviceUuid, ConnectionProjection>>,
}
impl MemoryStore {
    /// Inserts a device, explicit grant and connectivity projection.
    ///
    /// # Errors
    /// Returns unavailable if the lock was poisoned.
    pub fn insert(
        &self,
        record: RegisteredDevice,
        grant: AccessGrant,
        connection: ConnectionProjection,
    ) -> Result<(), UseCaseError> {
        let device_uuid = record.registration.device_uuid();
        self.records
            .write()
            .map_err(|_| UseCaseError::Unavailable)?
            .insert(device_uuid, record);
        self.grants
            .write()
            .map_err(|_| UseCaseError::Unavailable)?
            .push(grant);
        self.connections
            .write()
            .map_err(|_| UseCaseError::Unavailable)?
            .insert(device_uuid, connection);
        Ok(())
    }
}
impl DeviceRegistry for MemoryStore {
    fn get(&self, device_uuid: DeviceUuid) -> PortFuture<'_, Option<RegisteredDevice>> {
        Box::pin(async move {
            Ok(self
                .records
                .read()
                .map_err(|_| UseCaseError::Unavailable)?
                .get(&device_uuid)
                .cloned())
        })
    }
}
impl AccessGrantRepository for MemoryStore {
    fn count_granted<'a>(&'a self, principal: &'a PrincipalRef) -> PortFuture<'a, u64> {
        Box::pin(async move {
            let records = self.records.read().map_err(|_| UseCaseError::Unavailable)?;
            let grants = self.grants.read().map_err(|_| UseCaseError::Unavailable)?;
            u64::try_from(
                records
                    .keys()
                    .filter(|d| grants.iter().any(|g| g.permits(principal, **d)))
                    .count(),
            )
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
            let records = self.records.read().map_err(|_| UseCaseError::Unavailable)?;
            let grants = self.grants.read().map_err(|_| UseCaseError::Unavailable)?;
            Ok(records
                .keys()
                .copied()
                .filter(|d| {
                    after.is_none_or(|a| *d > a) && grants.iter().any(|g| g.permits(principal, *d))
                })
                .take(limit)
                .collect())
        })
    }
    fn permits<'a>(
        &'a self,
        principal: &'a PrincipalRef,
        device_uuid: DeviceUuid,
    ) -> PortFuture<'a, bool> {
        Box::pin(async move {
            Ok(self
                .grants
                .read()
                .map_err(|_| UseCaseError::Unavailable)?
                .iter()
                .any(|g| g.permits(principal, device_uuid)))
        })
    }

    fn active_incarnation<'a>(
        &'a self,
        principal: &'a PrincipalRef,
        device_uuid: DeviceUuid,
    ) -> PortFuture<'a, Option<rdc_server_domain::GrantIncarnation>> {
        Box::pin(async move {
            Ok(self
                .permits(principal, device_uuid)
                .await?
                .then_some(rdc_server_domain::GrantIncarnation::LEGACY))
        })
    }
}
impl ConnectionDirectory for MemoryStore {
    fn projection(&self, device_uuid: DeviceUuid) -> PortFuture<'_, ConnectionProjection> {
        Box::pin(async move {
            Ok(self
                .connections
                .read()
                .map_err(|_| UseCaseError::Unavailable)?
                .get(&device_uuid)
                .copied()
                .unwrap_or_default())
        })
    }
}

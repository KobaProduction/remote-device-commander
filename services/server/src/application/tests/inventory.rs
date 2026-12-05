//! Observable inventory authorization and offline capability behavior.
use rdc_server_application::*;
use rdc_server_domain::{
    DeviceRegistration, DeviceUuid, DomainError, KeyFingerprint, PrincipalRef,
};
use std::sync::Arc;

struct Fake {
    records: Vec<RegisteredDevice>,
    grants: Vec<DeviceUuid>,
}
impl DeviceRegistry for Fake {
    fn get(&self, device_uuid: DeviceUuid) -> PortFuture<'_, Option<RegisteredDevice>> {
        Box::pin(async move {
            Ok(self
                .records
                .iter()
                .find(|r| r.registration.device_uuid() == device_uuid)
                .cloned())
        })
    }
}
impl AccessGrantRepository for Fake {
    fn count_granted<'a>(&'a self, _: &'a PrincipalRef) -> PortFuture<'a, u64> {
        Box::pin(
            async move { u64::try_from(self.grants.len()).map_err(|_| UseCaseError::Unavailable) },
        )
    }

    fn granted_after<'a>(
        &'a self,
        _principal: &'a PrincipalRef,
        after: Option<DeviceUuid>,
        limit: usize,
    ) -> PortFuture<'a, Vec<DeviceUuid>> {
        Box::pin(async move {
            Ok(self
                .grants
                .iter()
                .copied()
                .filter(|d| after.is_none_or(|a| *d > a))
                .take(limit)
                .collect())
        })
    }
    fn permits<'a>(
        &'a self,
        _principal: &'a PrincipalRef,
        device_uuid: DeviceUuid,
    ) -> PortFuture<'a, bool> {
        Box::pin(async move { Ok(self.grants.contains(&device_uuid)) })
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
impl ConnectionDirectory for Fake {
    fn projection(&self, _device_uuid: DeviceUuid) -> PortFuture<'_, ConnectionProjection> {
        Box::pin(async {
            Ok(ConnectionProjection {
                online: false,
                generation: Some(u64::MAX),
                capabilities: Capabilities {
                    terminal: true,
                    files: true,
                    http_proxy: true,
                },
                last_seen_unix_ms: None,
            })
        })
    }
}
fn setup() -> Result<(Inventory, PrincipalRef, DeviceUuid, DeviceUuid), DomainError> {
    let first = DeviceUuid::new(
        "00000000-0000-0000-0000-000000000001"
            .parse()
            .map_err(|_| DomainError::NilUuid)?,
    )?;
    let second = DeviceUuid::new(
        "00000000-0000-0000-0000-000000000002"
            .parse()
            .map_err(|_| DomainError::NilUuid)?,
    )?;
    let records = [first, second]
        .into_iter()
        .map(|d| {
            Ok(RegisteredDevice {
                registration: DeviceRegistration::pending(
                    d,
                    "private host".into(),
                    KeyFingerprint::new([1; 32]),
                )?,
                os: OperatingSystem::Linux,
                architecture: "aarch64".into(),
            })
        })
        .collect::<Result<Vec<_>, DomainError>>()?;
    let fake = Arc::new(Fake {
        records,
        grants: vec![first],
    });
    Ok((
        Inventory::new(fake.clone(), fake.clone(), fake),
        PrincipalRef::new("issuer".into(), "alice".into())?,
        first,
        second,
    ))
}

#[tokio::test]
async fn inventory_filters_inaccessible_devices_and_offline_capabilities()
-> Result<(), Box<dyn std::error::Error>> {
    let (inventory, principal, first, _) = setup()?;
    let result = inventory
        .list(
            &principal,
            InventoryPage::new(50, None).map_err(|e| format!("{e:?}"))?,
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(result.items.len(), 1);
    assert_eq!(result.items[0].device_uuid, first);
    assert_eq!(
        result.items[0].connection.capabilities,
        Capabilities::default()
    );
    assert_eq!(result.items[0].connection.generation, None);
    assert_eq!(result.next_after, None);
    Ok(())
}

#[tokio::test]
async fn inaccessible_read_is_masked_and_limits_are_checked()
-> Result<(), Box<dyn std::error::Error>> {
    let (inventory, principal, _, hidden) = setup()?;
    assert!(matches!(
        inventory.get(&principal, hidden).await,
        Err(UseCaseError::NotFound)
    ));
    assert!(matches!(
        InventoryPage::new(0, None),
        Err(UseCaseError::InvalidInput)
    ));
    assert!(matches!(
        InventoryPage::new(101, None),
        Err(UseCaseError::InvalidInput)
    ));
    Ok(())
}

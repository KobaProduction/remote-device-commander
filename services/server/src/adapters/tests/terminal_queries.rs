//! Application authorization behavior under real adapter test dependencies.
#[cfg(test)]
mod tests {
    use rdc_server_application::routing::ConnectionLease;
    use rdc_server_application::terminals::*;
    use rdc_server_application::{
        AccessGrantRepository, Capabilities, ConnectionDirectory, ConnectionProjection,
        DeviceRegistry, OperatingSystem, RegisteredDevice,
    };
    use rdc_server_application::{Inventory, PortFuture, UseCaseError};
    use rdc_server_domain::{
        DeviceRegistration, KeyFingerprint,
        route::{ConnectionUuid, DeviceBootUuid, ServerEpochUuid},
    };
    use rdc_server_domain::{DeviceUuid, PrincipalRef};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use uuid::Uuid;

    struct Store {
        granted: bool,
        online: bool,
        terminal: bool,
    }
    impl DeviceRegistry for Store {
        fn get(&self, device_uuid: DeviceUuid) -> PortFuture<'_, Option<RegisteredDevice>> {
            Box::pin(async move {
                let key = KeyFingerprint::new([1; 32]);
                let mut registration =
                    DeviceRegistration::pending(device_uuid, "test device".into(), key)
                        .map_err(|_| UseCaseError::Unavailable)?;
                registration
                    .approve(key)
                    .map_err(|_| UseCaseError::Unavailable)?;
                Ok(Some(RegisteredDevice {
                    registration,
                    os: OperatingSystem::Linux,
                    architecture: "x86_64".into(),
                }))
            })
        }
    }
    impl AccessGrantRepository for Store {
        fn granted_after<'a>(
            &'a self,
            _caller: &'a PrincipalRef,
            _after: Option<DeviceUuid>,
            _limit: usize,
        ) -> PortFuture<'a, Vec<DeviceUuid>> {
            Box::pin(async { Ok(vec![]) })
        }
        fn permits<'a>(
            &'a self,
            _caller: &'a PrincipalRef,
            _device_uuid: DeviceUuid,
        ) -> PortFuture<'a, bool> {
            Box::pin(async { Ok(self.granted) })
        }
    }
    impl ConnectionDirectory for Store {
        fn projection(&self, _device_uuid: DeviceUuid) -> PortFuture<'_, ConnectionProjection> {
            Box::pin(async {
                Ok(ConnectionProjection {
                    online: self.online,
                    last_seen_unix_ms: Some(1),
                    generation: self.online.then_some(1),
                    capabilities: Capabilities {
                        terminal: self.terminal,
                        files: false,
                        http_proxy: false,
                    },
                })
            })
        }
    }
    struct Route {
        lease: ConnectionLease,
        available: bool,
    }
    impl CurrentTerminalRoute for Route {
        fn current(&self, _device_uuid: DeviceUuid) -> PortFuture<'_, Option<ConnectionLease>> {
            Box::pin(async { Ok(self.available.then_some(self.lease)) })
        }
    }
    struct Reader {
        calls: AtomicUsize,
    }
    impl TerminalReader for Reader {
        fn list(&self, _route: ConnectionLease) -> TerminalFuture<'_, Vec<TerminalSession>> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Box::pin(async { Ok(Vec::new()) })
        }
    }
    #[derive(Clone, Copy)]
    enum FixtureMode {
        Authorized,
        Denied,
        Offline,
        Disabled,
        MissingRoute,
    }
    struct Fixture {
        service: TerminalQueries,
        reader: Arc<Reader>,
        caller: PrincipalRef,
        device: DeviceUuid,
    }
    fn fixture(mode: FixtureMode) -> Result<Fixture, Box<dyn std::error::Error>> {
        let granted = !matches!(mode, FixtureMode::Denied);
        let online = !matches!(mode, FixtureMode::Offline);
        let terminal = !matches!(mode, FixtureMode::Disabled);
        let available = !matches!(mode, FixtureMode::MissingRoute);
        let device = DeviceUuid::new(Uuid::from_u128(1))?;
        let caller = PrincipalRef::new("issuer".into(), "subject".into())?;
        let store = Arc::new(Store {
            granted,
            online,
            terminal,
        });
        let inventory = Arc::new(Inventory::new(store.clone(), store.clone(), store));
        let route = Arc::new(Route {
            lease: ConnectionLease {
                device_uuid: device,
                boot_uuid: DeviceBootUuid::new(Uuid::from_u128(2))?,
                connection_uuid: ConnectionUuid::new(Uuid::from_u128(3))?,
                server_epoch_uuid: ServerEpochUuid::new(Uuid::from_u128(4))?,
                generation: 1,
            },
            available,
        });
        let reader = Arc::new(Reader {
            calls: AtomicUsize::new(0),
        });
        let service = TerminalQueries::new(inventory, route, reader.clone());
        Ok(Fixture {
            service,
            reader,
            caller,
            device,
        })
    }

    #[tokio::test]
    async fn denied_device_never_dispatches_terminal_query()
    -> Result<(), Box<dyn std::error::Error>> {
        let Fixture {
            service,
            reader,
            caller,
            device,
        } = fixture(FixtureMode::Denied)?;
        assert_eq!(
            service.list(&caller, device).await,
            Err(TerminalError::NotFound)
        );
        assert_eq!(reader.calls.load(Ordering::Relaxed), 0);
        Ok(())
    }

    #[tokio::test]
    async fn offline_or_disabled_device_never_dispatches() -> Result<(), Box<dyn std::error::Error>>
    {
        for (mode, expected) in [
            (FixtureMode::Offline, TerminalError::DeviceUnavailable),
            (FixtureMode::Disabled, TerminalError::CapabilityDisabled),
        ] {
            let Fixture {
                service,
                reader,
                caller,
                device,
            } = fixture(mode)?;
            assert_eq!(service.list(&caller, device).await, Err(expected));
            assert_eq!(reader.calls.load(Ordering::Relaxed), 0);
        }
        Ok(())
    }

    #[tokio::test]
    async fn missing_route_cannot_be_replaced_with_a_guessed_lease()
    -> Result<(), Box<dyn std::error::Error>> {
        let Fixture {
            service,
            reader,
            caller,
            device,
        } = fixture(FixtureMode::MissingRoute)?;
        assert_eq!(
            service.list(&caller, device).await,
            Err(TerminalError::DeviceUnavailable)
        );
        assert_eq!(reader.calls.load(Ordering::Relaxed), 0);
        Ok(())
    }

    #[tokio::test]
    async fn authorized_device_reads_through_current_route()
    -> Result<(), Box<dyn std::error::Error>> {
        let Fixture {
            service,
            reader,
            caller,
            device,
        } = fixture(FixtureMode::Authorized)?;
        assert_eq!(service.list(&caller, device).await, Ok(vec![]));
        assert_eq!(reader.calls.load(Ordering::Relaxed), 1);
        Ok(())
    }
}

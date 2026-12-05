//! Common connection lifecycle, stale fences and bounded liveness.
use rdc_server_adapters::{live_routes::LiveRoutes, memory::MemoryStore};
use rdc_server_application::{
    Capabilities, ConnectionDirectory, ConnectionProjection, OperatingSystem, RegisteredDevice,
    routing::{Clock, ConnectionLifecycle, ConnectionOffer, RoutingError, VerifiedDevice},
};
use rdc_server_domain::{
    AccessGrant, DeviceRegistration, DeviceUuid, KeyFingerprint, PrincipalRef,
    route::{DeviceBootUuid, ServerEpochUuid},
};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
struct TestClock(AtomicU64);
impl Clock for TestClock {
    fn unix_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
    fn monotonic_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}
#[tokio::test]
async fn authenticated_reconnect_fences_late_packets_and_bounds_dead_routes()
-> Result<(), Box<dyn std::error::Error>> {
    let store = Arc::new(MemoryStore::default());
    let device_uuid = DeviceUuid::new("00000000-0000-0000-0000-000000000001".parse()?)?;
    let key = KeyFingerprint::new([1; 32]);
    let mut registration = DeviceRegistration::pending(device_uuid, "actual device".into(), key)?;
    registration.approve(key)?;
    store
        .insert(
            RegisteredDevice {
                registration,
                os: OperatingSystem::Linux,
                architecture: "aarch64".into(),
            },
            AccessGrant::new(
                PrincipalRef::new("issuer".into(), "alice".into())?,
                device_uuid,
            ),
            ConnectionProjection::default(),
        )
        .map_err(|e| format!("{e:?}"))?;
    let routes = Arc::new(LiveRoutes::new(
        ServerEpochUuid::new("00000000-0000-0000-0000-000000000002".parse()?)?,
        store.clone(),
    ));
    let clock = Arc::new(TestClock(AtomicU64::new(1000)));
    let lifecycle = ConnectionLifecycle::new(store, routes.clone(), clock);
    let device = VerifiedDevice {
        device_uuid,
        key,
        expires_unix_ms: 100_000,
    };
    let offer = ConnectionOffer {
        boot_uuid: DeviceBootUuid::new("00000000-0000-0000-0000-000000000003".parse()?)?,
        capabilities: Capabilities {
            terminal: true,
            files: false,
            http_proxy: false,
        },
    };
    assert!(matches!(
        lifecycle
            .connect(
                VerifiedDevice {
                    key: KeyFingerprint::new([2; 32]),
                    ..device
                },
                offer
            )
            .await,
        Err(RoutingError::Unauthenticated)
    ));
    let first = lifecycle
        .connect(device, offer)
        .await
        .map_err(|e| format!("{e:?}"))?;
    let second = lifecycle
        .connect(device, offer)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(second.generation, first.generation + 1);
    assert!(matches!(
        lifecycle.heartbeat(device, first).await,
        Err(RoutingError::StaleConnection)
    ));
    lifecycle
        .disconnect(first)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(
        routes
            .projection(device_uuid)
            .await
            .map_err(|e| format!("{e:?}"))?
            .online
    );
    assert_eq!(routes.sweep_at(0, 46_001).map_err(|e| format!("{e:?}"))?, 1);
    assert!(
        !routes
            .projection(device_uuid)
            .await
            .map_err(|e| format!("{e:?}"))?
            .online
    );
    Ok(())
}

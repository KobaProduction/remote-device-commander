//! Atomic runtime connection projections; stale channels cannot overwrite replacements.
use rdc_server_application::{
    Capabilities, ConnectionDirectory, ConnectionProjection, DeviceRegistry, PortFuture,
    UseCaseError,
    registry::RouteRevoker,
    routing::{Clock, ConnectionLease, ConnectionOffer, ConnectionStore, VerifiedDevice},
    terminals::CurrentTerminalRoute,
};
use rdc_server_domain::{
    DeviceUuid, EnrollmentStatus,
    route::{ConnectionUuid, ServerEpochUuid},
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Instant, SystemTime, UNIX_EPOCH},
};
/// Runtime UTC clock, never imported by domain/application.
pub struct SystemClock {
    started: Instant,
}
impl Default for SystemClock {
    fn default() -> Self {
        Self {
            started: Instant::now(),
        }
    }
}
impl Clock for SystemClock {
    fn unix_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| u64::try_from(d.as_millis()).ok())
            .unwrap_or(0)
    }
    fn monotonic_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}
struct Route {
    lease: ConnectionLease,
    registration_revision: u64,
    projection: ConnectionProjection,
    expires_unix_ms: u64,
    last_heartbeat_mono_ms: u64,
}
struct State {
    routes: BTreeMap<DeviceUuid, Route>,
    generations: BTreeMap<DeviceUuid, u64>,
    last_seen: BTreeMap<DeviceUuid, u64>,
}
/// One fresh process epoch and serialized per-device generation.
pub struct LiveRoutes {
    epoch: ServerEpochUuid,
    registry: Arc<dyn DeviceRegistry>,
    state: Mutex<State>,
}
impl LiveRoutes {
    /// Starts a fresh server epoch; the runtime supplies its random UUID.
    #[must_use]
    pub fn new(epoch: ServerEpochUuid, registry: Arc<dyn DeviceRegistry>) -> Self {
        Self {
            epoch,
            registry,
            state: Mutex::new(State {
                routes: BTreeMap::new(),
                generations: BTreeMap::new(),
                last_seen: BTreeMap::new(),
            }),
        }
    }
    /// Expires credential-dead or heartbeat-dead routes.
    ///
    /// # Errors
    /// Returns unavailable for a poisoned runtime lock.
    pub fn sweep_at(&self, now_unix_ms: u64, now_mono_ms: u64) -> Result<usize, UseCaseError> {
        let mut state = self.state.lock().map_err(|_| UseCaseError::Unavailable)?;
        let before = state.routes.len();
        state.routes.retain(|_, route| {
            now_unix_ms < route.expires_unix_ms
                && now_mono_ms.saturating_sub(route.last_heartbeat_mono_ms) <= 45_000
        });
        Ok(before - state.routes.len())
    }
    /// Checks a complete fence without changing route state.
    ///
    /// # Errors
    /// Returns unavailable for a poisoned runtime lock.
    pub async fn is_current(&self, lease: ConnectionLease) -> Result<bool, UseCaseError> {
        let revision = self
            .state
            .lock()
            .map_err(|_| UseCaseError::Unavailable)?
            .routes
            .get(&lease.device_uuid)
            .filter(|route| route.lease == lease)
            .map(|route| route.registration_revision);
        let Some(revision) = revision else {
            return Ok(false);
        };
        let approved = self
            .registry
            .get(lease.device_uuid)
            .await?
            .is_some_and(|record| {
                record.registration.status() == EnrollmentStatus::Approved
                    && record.registration.revision() == revision
            });
        if !approved {
            self.close_if_current(lease).await?;
            return Ok(false);
        }
        Ok(self
            .state
            .lock()
            .map_err(|_| UseCaseError::Unavailable)?
            .routes
            .get(&lease.device_uuid)
            .is_some_and(|route| route.lease == lease))
    }
}
impl CurrentTerminalRoute for LiveRoutes {
    fn current(&self, device_uuid: DeviceUuid) -> PortFuture<'_, Option<ConnectionLease>> {
        Box::pin(async move {
            let lease = self
                .state
                .lock()
                .map_err(|_| UseCaseError::Unavailable)?
                .routes
                .get(&device_uuid)
                .map(|route| route.lease);
            match lease {
                Some(lease) if self.is_current(lease).await? => Ok(Some(lease)),
                _ => Ok(None),
            }
        })
    }
}
impl ConnectionStore for LiveRoutes {
    fn accept(
        &self,
        device: VerifiedDevice,
        registration_revision: u64,
        offer: ConnectionOffer,
        now_ms: u64,
        monotonic_ms: u64,
    ) -> PortFuture<'_, ConnectionLease> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| UseCaseError::Unavailable)?;
            let generation = state
                .generations
                .get(&device.device_uuid)
                .copied()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or(UseCaseError::Unavailable)?;
            let connection_uuid =
                ConnectionUuid::new(uuid::Uuid::new_v4()).map_err(|_| UseCaseError::Unavailable)?;
            let lease = ConnectionLease {
                device_uuid: device.device_uuid,
                boot_uuid: offer.boot_uuid,
                connection_uuid,
                server_epoch_uuid: self.epoch,
                generation,
            };
            state.generations.insert(device.device_uuid, generation);
            state.last_seen.insert(device.device_uuid, now_ms);
            state.routes.insert(
                device.device_uuid,
                Route {
                    lease,
                    registration_revision,
                    expires_unix_ms: device.expires_unix_ms,
                    last_heartbeat_mono_ms: monotonic_ms,
                    projection: ConnectionProjection {
                        online: true,
                        last_seen_unix_ms: Some(now_ms),
                        generation: Some(generation),
                        capabilities: offer.capabilities,
                    },
                },
            );
            Ok(lease)
        })
    }
    fn heartbeat(
        &self,
        lease: ConnectionLease,
        now_ms: u64,
        monotonic_ms: u64,
    ) -> PortFuture<'_, bool> {
        Box::pin(async move {
            if !self.is_current(lease).await? {
                return Ok(false);
            }
            let mut state = self.state.lock().map_err(|_| UseCaseError::Unavailable)?;
            let Some(route) = state
                .routes
                .get_mut(&lease.device_uuid)
                .filter(|r| r.lease == lease)
            else {
                return Ok(false);
            };
            route.projection.last_seen_unix_ms = Some(now_ms);
            route.last_heartbeat_mono_ms = monotonic_ms;
            state.last_seen.insert(lease.device_uuid, now_ms);
            Ok(true)
        })
    }
    fn close_if_current(&self, lease: ConnectionLease) -> PortFuture<'_, bool> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| UseCaseError::Unavailable)?;
            if !state
                .routes
                .get(&lease.device_uuid)
                .is_some_and(|r| r.lease == lease)
            {
                return Ok(false);
            }
            state.routes.remove(&lease.device_uuid);
            Ok(true)
        })
    }
}
impl ConnectionDirectory for LiveRoutes {
    fn projection(&self, device_uuid: DeviceUuid) -> PortFuture<'_, ConnectionProjection> {
        Box::pin(async move {
            let current = self.current(device_uuid).await?;
            let state = self.state.lock().map_err(|_| UseCaseError::Unavailable)?;
            Ok(state
                .routes
                .get(&device_uuid)
                .filter(|route| Some(route.lease) == current)
                .map_or_else(
                    || ConnectionProjection {
                        online: false,
                        last_seen_unix_ms: state.last_seen.get(&device_uuid).copied(),
                        generation: None,
                        capabilities: Capabilities::default(),
                    },
                    |r| r.projection,
                ))
        })
    }
}
impl RouteRevoker for LiveRoutes {
    fn revoke(&self, device_uuid: DeviceUuid) -> PortFuture<'_, ()> {
        Box::pin(async move {
            self.state
                .lock()
                .map_err(|_| UseCaseError::Unavailable)?
                .routes
                .remove(&device_uuid);
            Ok(())
        })
    }
}

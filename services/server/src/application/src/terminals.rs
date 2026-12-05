//! Authenticated read-only terminal inventory: domain IDs and application-owned ports.
use crate::routing::ConnectionLease;
use crate::{Inventory, PortFuture, UseCaseError};
use rdc_server_domain::{DeviceUuid, PrincipalRef, route::TerminalSessionUuid};
use std::{future::Future, pin::Pin, sync::Arc};

/// Server-independent terminal lifecycle observed on a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalState {
    /// The process is still running.
    Running,
    /// The process exited.
    Exited,
    /// The process was terminated.
    Terminated,
}

/// A terminal session view free of Protobuf or operating-system adapters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalSession {
    /// Explicit session identity, not an operating-system PID.
    pub terminal_session_uuid: TerminalSessionUuid,
    /// The device-local process identifier.
    pub os_pid: u64,
    /// Current lifecycle state.
    pub state: TerminalState,
    /// Earliest retained output byte.
    pub retained_base: u64,
    /// Exclusive end of output byte range.
    pub output_end: u64,
    /// Available only after process exit.
    pub exit_code: Option<i32>,
    /// Last acknowledged input sequence; older clients do not expose it.
    pub input_sequence: Option<u64>,
    /// Whether all terminal output has been collected; absent on older clients.
    pub output_complete: Option<bool>,
}

/// Typed errors for terminal observations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalError {
    /// Invalid caller-supplied terminal command or cursor.
    InvalidInput,
    /// Mask an inaccessible or nonexistent device.
    NotFound,
    /// The device has no current authenticated connection.
    DeviceUnavailable,
    /// Current negotiated terminal capability is disabled.
    CapabilityDisabled,
    /// The addressed session is no longer available on this device.
    SessionNotFound,
    /// The device's bounded terminal resources are occupied.
    ResourceExhausted,
    /// The requested output cursor precedes retained output.
    CursorGap {
        /// Earliest retained byte position.
        retained_base: u64,
        /// Exclusive produced byte position.
        output_end: u64,
    },
    /// A conflicting ordered operation was rejected.
    OperationConflict,
    /// A sent request lost its final outcome.
    OutcomeIndeterminate,
    /// Infrastructure, transport or an invalid result is unavailable.
    Unavailable,
}
impl std::fmt::Display for TerminalError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}
impl std::error::Error for TerminalError {}

impl From<UseCaseError> for TerminalError {
    fn from(error: UseCaseError) -> Self {
        match error {
            UseCaseError::NotFound => Self::NotFound,
            UseCaseError::InvalidInput | UseCaseError::Unavailable => Self::Unavailable,
        }
    }
}

/// Async terminal-port result with stable application errors.
pub type TerminalFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, TerminalError>> + Send + 'a>>;

/// Current authenticated connection lookup; no fabricated lease is permitted.
pub trait CurrentTerminalRoute: Send + Sync {
    /// Loads the current server-issued route, if it exists.
    fn current(&self, device_uuid: DeviceUuid) -> PortFuture<'_, Option<ConnectionLease>>;
}

/// An adapter that fetches current device terminal sessions over a verified route.
pub trait TerminalReader: Send + Sync {
    /// Reads an authorized route without exposing Protobuf to the use case.
    fn list(&self, route: ConnectionLease) -> TerminalFuture<'_, Vec<TerminalSession>>;
}

/// Shared authorization and terminal-inventory use case.
pub struct TerminalQueries {
    inventory: Arc<Inventory>,
    routes: Arc<dyn CurrentTerminalRoute>,
    reader: Arc<dyn TerminalReader>,
}
impl TerminalQueries {
    /// Creates a query service from application-owned ports.
    #[must_use]
    pub fn new(
        inventory: Arc<Inventory>,
        routes: Arc<dyn CurrentTerminalRoute>,
        reader: Arc<dyn TerminalReader>,
    ) -> Self {
        Self {
            inventory,
            routes,
            reader,
        }
    }

    /// Lists sessions on an accessible, connected and terminal-capable device.
    ///
    /// # Errors
    /// Masks missing/denied devices and rejects missing routes or capabilities.
    pub async fn list(
        &self,
        caller: &PrincipalRef,
        device_uuid: DeviceUuid,
    ) -> Result<Vec<TerminalSession>, TerminalError> {
        let incarnation = self
            .inventory
            .grant_incarnation(caller, device_uuid)
            .await?;
        let view = self.inventory.get(caller, device_uuid).await?;
        if !view.connection.online {
            return Err(TerminalError::DeviceUnavailable);
        }
        if !view.connection.capabilities.terminal {
            return Err(TerminalError::CapabilityDisabled);
        }
        let route = self
            .routes
            .current(device_uuid)
            .await?
            .ok_or(TerminalError::DeviceUnavailable)?;
        if route.device_uuid != device_uuid {
            return Err(TerminalError::Unavailable);
        }
        self.inventory
            .require_incarnation(caller, device_uuid, incarnation)
            .await?;
        let result = self.reader.list(route).await;
        self.inventory
            .require_incarnation(caller, device_uuid, incarnation)
            .await?;
        result
    }
}

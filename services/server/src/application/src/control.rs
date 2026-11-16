//! Authorized remote terminal operations independent of MCP and Protobuf.
use crate::{
    Inventory,
    routing::ConnectionLease,
    terminals::{CurrentTerminalRoute, TerminalError, TerminalFuture, TerminalSession},
};
use rdc_server_domain::{DeviceUuid, PrincipalRef, route::TerminalSessionUuid};
use std::sync::Arc;

/// Validated input for a device-owned command shell.
#[derive(Clone)]
pub struct StartRequest {
    /// Nonempty command to run with the device client's privileges.
    pub command: String,
    /// Optional shell path; an empty value selects the device default.
    pub shell: String,
    /// Optional working directory, empty selects the configured device root.
    pub working_directory: String,
}

/// Explicit cursor-based terminal output, never an implicit shared reader.
#[derive(Clone)]
pub struct OutputSnapshot {
    /// Actual absolute first byte of this page.
    pub offset: u64,
    /// Bytes from the device; may not be UTF-8.
    pub data: Vec<u8>,
    /// Earliest currently retained byte.
    pub retained_base: u64,
    /// Exclusive end of the available output stream.
    pub output_end: u64,
}

/// Outbound port for native terminal operations over an authenticated device route.
pub trait TerminalCommandPort: Send + Sync {
    /// Start one new command invocation.
    fn start<'a>(
        &'a self,
        route: ConnectionLease,
        request: &'a StartRequest,
    ) -> TerminalFuture<'a, TerminalSession>;
    /// Read the requested range from one explicit terminal.
    fn read(
        &self,
        route: ConnectionLease,
        session: TerminalSessionUuid,
        cursor: u64,
        max_bytes: u32,
    ) -> TerminalFuture<'_, OutputSnapshot>;
    /// Terminate an explicitly selected managed terminal.
    fn terminate(
        &self,
        route: ConnectionLease,
        session: TerminalSessionUuid,
    ) -> TerminalFuture<'_, ()>;
}

/// Gate all commands by the currently authenticated caller, device grant and live route.
pub struct TerminalControl {
    inventory: Arc<Inventory>,
    routes: Arc<dyn CurrentTerminalRoute>,
    commands: Arc<dyn TerminalCommandPort>,
}
impl TerminalControl {
    /// Compose application-owned access and transport abstractions.
    #[must_use]
    pub fn new(
        inventory: Arc<Inventory>,
        routes: Arc<dyn CurrentTerminalRoute>,
        commands: Arc<dyn TerminalCommandPort>,
    ) -> Self {
        Self {
            inventory,
            routes,
            commands,
        }
    }
    async fn authorized_route(
        &self,
        caller: &PrincipalRef,
        device: DeviceUuid,
    ) -> Result<ConnectionLease, TerminalError> {
        let view = self.inventory.get(caller, device).await?;
        if !view.connection.online {
            return Err(TerminalError::DeviceUnavailable);
        }
        if !view.connection.capabilities.terminal {
            return Err(TerminalError::CapabilityDisabled);
        }
        let lease = self
            .routes
            .current(device)
            .await?
            .ok_or(TerminalError::DeviceUnavailable)?;
        if lease.device_uuid != device {
            return Err(TerminalError::Unavailable);
        }
        Ok(lease)
    }
    /// Start one terminal on a caller-authorized connected device.
    ///
    /// # Errors
    /// Rejects denied devices, disabled capabilities and malformed or oversized commands.
    pub async fn start(
        &self,
        caller: &PrincipalRef,
        device: DeviceUuid,
        request: &StartRequest,
    ) -> Result<TerminalSession, TerminalError> {
        if request.command.trim().is_empty()
            || request.command.len() > 8192
            || request.command.contains('\0')
            || request.shell.len() > 512
            || request.working_directory.len() > 4096
            || request.shell.contains('\0')
            || request.working_directory.contains('\0')
        {
            return Err(TerminalError::InvalidInput);
        }
        let route = self.authorized_route(caller, device).await?;
        self.commands.start(route, request).await
    }
    /// Read one explicit session using an absolute byte cursor.
    ///
    /// # Errors
    /// Rejects inaccessible devices, invalid read sizes and lost connectivity.
    pub async fn read(
        &self,
        caller: &PrincipalRef,
        device: DeviceUuid,
        session: TerminalSessionUuid,
        cursor: u64,
        max_bytes: u32,
    ) -> Result<OutputSnapshot, TerminalError> {
        if !(1..=8192).contains(&max_bytes) {
            return Err(TerminalError::InvalidInput);
        }
        let route = self.authorized_route(caller, device).await?;
        self.commands.read(route, session, cursor, max_bytes).await
    }
    /// Terminate one caller-authorized managed session; never arbitrary OS PIDs.
    ///
    /// # Errors
    /// Rejects inaccessible devices, disabled capabilities or lost connectivity.
    pub async fn terminate(
        &self,
        caller: &PrincipalRef,
        device: DeviceUuid,
        session: TerminalSessionUuid,
    ) -> Result<(), TerminalError> {
        let route = self.authorized_route(caller, device).await?;
        self.commands.terminate(route, session).await
    }
}

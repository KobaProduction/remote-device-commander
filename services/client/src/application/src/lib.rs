//! Typed device use cases. No wire, network SDK or OS implementation lives here.
pub mod reconnect;
pub mod terminal;
use terminal::{TerminalOutput, TerminalSnapshot};

use rdc_client_domain::{
    Error, LoopbackTarget, OperationUuid, ProxyPolicy, RouteFence, TerminalSessionUuid,
};

/// Input to an explicitly requested terminal launch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StartTerminal {
    /// Shell command; never written to telemetry by these use cases.
    pub command: String,
    /// Explicit executable shell selection.
    pub shell: String,
    /// Explicit working directory interpreted by the OS adapter.
    pub working_directory: String,
}

/// Device-owned terminal effect boundary.
pub trait TerminalPort {
    /// Start a terminal and return its newly generated explicit identity.
    ///
    /// # Errors
    /// Returns a typed failure when the requested device effect cannot be completed.
    fn start(&mut self, command: &StartTerminal) -> Result<TerminalSessionUuid, Error>;
    /// Apply the current downward-negotiated resource budget without OS I/O.
    /// # Errors
    /// Rejects unsupported or excessive budgets.
    fn configure_limit(&mut self, _: usize) -> Result<(), Error> {
        Err(Error::CapabilityDisabled)
    }
    /// Inspect one known owned terminal.
    /// # Errors
    /// Returns a typed capability/resource/OS failure.
    fn snapshot(&mut self, _: TerminalSessionUuid) -> Result<TerminalSnapshot, Error> {
        Err(Error::CapabilityDisabled)
    }
    /// List only terminals owned by this client boot.
    /// # Errors
    /// Returns a typed capability or OS failure.
    fn list(&mut self) -> Result<Vec<TerminalSnapshot>, Error> {
        Err(Error::CapabilityDisabled)
    }
    /// Read one byte window without changing another reader's cursor.
    /// # Errors
    /// Rejects missing resources, cursor gaps/future positions and excessive bounds.
    fn read(&mut self, _: TerminalSessionUuid, _: u64, _: usize) -> Result<TerminalOutput, Error> {
        Err(Error::CapabilityDisabled)
    }
    /// Write one explicitly sequenced input chunk.
    /// # Errors
    /// Rejects resource/sequence errors; uncertain OS writes remain indeterminate.
    fn write(&mut self, _: TerminalSessionUuid, _: u64, _: &[u8]) -> Result<(), Error> {
        Err(Error::CapabilityDisabled)
    }
    /// Resize one explicitly selected pseudo console.
    /// # Errors
    /// Rejects missing resources, invalid dimensions or OS failure.
    fn resize(&mut self, _: TerminalSessionUuid, _: u16, _: u16) -> Result<(), Error> {
        Err(Error::CapabilityDisabled)
    }
    /// Terminate and reap one owned terminal console.
    /// # Errors
    /// Rejects missing resources or unsuccessful OS cleanup.
    fn terminate(&mut self, _: TerminalSessionUuid) -> Result<(), Error> {
        Err(Error::CapabilityDisabled)
    }
}

/// Device-owned loopback connection boundary.
pub trait LoopbackPort {
    /// Open only the already-authorized literal loopback target.
    ///
    /// # Errors
    /// Returns a typed failure when the requested device effect cannot be completed.
    fn open(&mut self, target: LoopbackTarget) -> Result<(), Error>;
}

struct LaunchRecord {
    request: StartTerminal,
    result: Result<TerminalSessionUuid, Error>,
}

/// Composition of route and immutable capability checks around device effects.
pub struct Device<T, H> {
    active_route: RouteFence,
    proxy: ProxyPolicy,
    terminals: T,
    loopback: H,
    launches: std::collections::BTreeMap<OperationUuid, LaunchRecord>,
    retired_epochs: std::collections::BTreeSet<rdc_client_domain::ServerEpochUuid>,
}

impl<T: TerminalPort, H: LoopbackPort> Device<T, H> {
    /// Compose a device after the adapter authenticates and accepts its route.
    #[must_use]
    pub const fn new(
        active_route: RouteFence,
        proxy: ProxyPolicy,
        terminals: T,
        loopback: H,
    ) -> Self {
        Self {
            active_route,
            proxy,
            terminals,
            loopback,
            launches: std::collections::BTreeMap::new(),
            retired_epochs: std::collections::BTreeSet::new(),
        }
    }
    /// Launch only on the current authenticated route.
    ///
    /// # Errors
    /// Returns a typed failure for invalid input, denied policy or an unsuccessful adapter operation.
    pub fn start_terminal(
        &mut self,
        route: RouteFence,
        command: &StartTerminal,
    ) -> Result<TerminalSessionUuid, Error> {
        self.active_route.require_current(route)?;
        self.terminals.start(command)
    }
    /// Check both route and local startup policy before any loopback IO.
    ///
    /// # Errors
    /// Returns a typed failure for invalid input, denied policy or an unsuccessful adapter operation.
    pub fn open_proxy(&mut self, route: RouteFence, target: LoopbackTarget) -> Result<(), Error> {
        self.active_route.require_current(route)?;
        self.proxy.authorize()?;
        self.loopback.open(target)
    }
    /// Execute an explicit operation identity without replaying an uncertain launch.
    ///
    /// # Errors
    /// Rejects stale routes, changed retransmissions, bounded ledger exhaustion or OS failure.
    pub fn start_terminal_once(
        &mut self,
        route: RouteFence,
        operation: OperationUuid,
        command: &StartTerminal,
    ) -> Result<TerminalSessionUuid, Error> {
        self.active_route.require_current(route)?;
        if let Some(previous) = self.launches.get(&operation) {
            return if previous.request == *command {
                previous.result
            } else {
                Err(Error::OperationConflict)
            };
        }
        if self.launches.len() >= 128 {
            return Err(Error::ResourceExhausted);
        }
        if command.command.is_empty()
            || command.command.len() > 16384
            || command.shell.len() > 256
            || command.working_directory.len() > 4096
            || [&command.command, &command.shell, &command.working_directory]
                .iter()
                .any(|part| part.contains('\0'))
        {
            return Err(Error::InvalidArgument);
        }
        self.launches.insert(
            operation,
            LaunchRecord {
                request: command.clone(),
                result: Err(Error::OutcomeIndeterminate),
            },
        );
        let result = self.terminals.start(command).map_err(|error| {
            if error == Error::Io {
                Error::OutcomeIndeterminate
            } else {
                error
            }
        });
        if let Some(record) = self.launches.get_mut(&operation) {
            record.result = result;
        }
        result
    }
    /// Accept a Welcome only after a fresh authenticated transport handshake.
    /// # Errors
    /// Rejects device/boot mismatch, reused epochs and stale/conflicting generations.
    pub fn accept_authenticated_welcome(&mut self, route: RouteFence) -> Result<(), Error> {
        if route.device_uuid != self.active_route.device_uuid
            || route.boot_uuid != self.active_route.boot_uuid
            || route.generation == 0
        {
            return Err(Error::StaleConnection);
        }
        if route == self.active_route {
            return Ok(());
        }
        if route.server_epoch_uuid == self.active_route.server_epoch_uuid {
            if route.generation <= self.active_route.generation {
                return Err(Error::StaleConnection);
            }
        } else {
            if self.retired_epochs.contains(&route.server_epoch_uuid) {
                return Err(Error::StaleConnection);
            }
            if self.retired_epochs.len() >= 128 {
                return Err(Error::ResourceExhausted);
            }
            self.retired_epochs
                .insert(self.active_route.server_epoch_uuid);
        }
        self.active_route = route;
        Ok(())
    }
    /// Apply a negotiated terminal bound after authenticated route acceptance.
    /// # Errors
    /// Rejects stale routes or unsupported/excessive resource bounds.
    pub fn configure_terminal_limit(
        &mut self,
        route: RouteFence,
        maximum: usize,
    ) -> Result<(), Error> {
        self.active_route.require_current(route)?;
        self.terminals.configure_limit(maximum)
    }
    /// Inspect an explicitly addressed terminal on the current route.
    /// # Errors
    /// Rejects stale routes and resource/OS failures.
    pub fn terminal(
        &mut self,
        route: RouteFence,
        session: TerminalSessionUuid,
    ) -> Result<TerminalSnapshot, Error> {
        self.active_route.require_current(route)?;
        self.terminals.snapshot(session)
    }
    /// List only this client's owned terminal resources on the current route.
    /// # Errors
    /// Rejects stale routes and resource/OS failures.
    pub fn terminals(&mut self, route: RouteFence) -> Result<Vec<TerminalSnapshot>, Error> {
        self.active_route.require_current(route)?;
        self.terminals.list()
    }
    /// Read an independent byte cursor on the current route.
    /// # Errors
    /// Rejects stale routes, missing sessions, gaps and invalid bounds.
    pub fn read_terminal(
        &mut self,
        route: RouteFence,
        session: TerminalSessionUuid,
        cursor: u64,
        maximum: usize,
    ) -> Result<TerminalOutput, Error> {
        self.active_route.require_current(route)?;
        self.terminals.read(session, cursor, maximum)
    }
    /// Send ordered input on the current route.
    /// # Errors
    /// Rejects stale routes, invalid input ordering and uncertain OS failures.
    pub fn write_terminal(
        &mut self,
        route: RouteFence,
        session: TerminalSessionUuid,
        sequence: u64,
        bytes: &[u8],
    ) -> Result<(), Error> {
        self.active_route.require_current(route)?;
        self.terminals.write(session, sequence, bytes)
    }
    /// Resize on the current route.
    /// # Errors
    /// Rejects stale routes, missing sessions and invalid dimensions.
    pub fn resize_terminal(
        &mut self,
        route: RouteFence,
        session: TerminalSessionUuid,
        columns: u16,
        rows: u16,
    ) -> Result<(), Error> {
        self.active_route.require_current(route)?;
        self.terminals.resize(session, columns, rows)
    }
    /// Terminate only an explicit owned terminal on the current route.
    /// # Errors
    /// Rejects stale routes, missing sessions and OS cleanup failure.
    pub fn terminate_terminal(
        &mut self,
        route: RouteFence,
        session: TerminalSessionUuid,
    ) -> Result<(), Error> {
        self.active_route.require_current(route)?;
        self.terminals.terminate(session)
    }
    /// Return ports for orderly shutdown and focused adapter evidence.
    #[must_use]
    pub fn into_ports(self) -> (T, H) {
        (self.terminals, self.loopback)
    }
}

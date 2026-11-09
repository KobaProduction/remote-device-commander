//! Ports owned by application, implemented by future OS/transport adapters.

use crate::error::PortError;
use rdc_client_domain::{
    ids::{SessionId, TransferId},
    terminal::TerminalSession,
    transfer::Transfer,
};
use std::{fmt, future::Future, pin::Pin};

/// Object-safe asynchronous port future.
pub type PortFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Terminal session persistence; compare-and-swap prevents lost cursor updates.
pub trait SessionStore: Send + Sync {
    /// Read a session by its internal identity, never by recycled PID.
    fn get(&self, id: SessionId) -> PortFuture<'_, Result<Option<TerminalSession>, PortError>>;

    /// Save an updated session only if previous state is unchanged.
    fn compare_and_swap(
        &self,
        previous: TerminalSession,
        updated: TerminalSession,
    ) -> PortFuture<'_, Result<(), PortError>>;
}

/// Durable or bounded transfer state store, unrelated to bytes on disk.
pub trait TransferStore: Send + Sync {
    /// Find transfer state.
    fn get(&self, id: TransferId) -> PortFuture<'_, Result<Option<Transfer>, PortError>>;

    /// Update only if progress has not changed concurrently.
    fn compare_and_swap(
        &self,
        previous: Transfer,
        updated: Transfer,
    ) -> PortFuture<'_, Result<(), PortError>>;
}

/// Native terminal adapter contract; no runtime implementation yet.
pub trait TerminalExecutor: Send + Sync {
    /// Spawn via an allowed shell, with OS isolation and policy configured by runtime.
    fn spawn(&self, request: StartTerminal) -> PortFuture<'_, Result<ProcessHandle, PortError>>;

    /// Stop and reap a known session; bare OS PIDs are never remote identities.
    fn terminate(&self, session: SessionId) -> PortFuture<'_, Result<(), PortError>>;
}

/// OS terminal launch request, produced only after an authenticated policy decision.
#[derive(Clone, PartialEq, Eq)]
pub struct StartTerminal {
    /// Internal unique session identifier.
    pub session: SessionId,
    /// OS-specific configured shell identifier, not an unchecked executable path.
    pub shell: String,
    /// Command text; never emit it to diagnostics by default.
    pub command: String,
}

impl fmt::Debug for StartTerminal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StartTerminal")
            .field("session", &self.session)
            .field("shell", &self.shell)
            .field("command", &"<redacted>")
            .finish()
    }
}

/// OS process handle local to a single client boot; not an MCP session identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessHandle {
    /// Child process PID, for OS adapter bookkeeping only.
    pub os_pid: u32,
}

/// Native transfer adapter boundary; file authorization and integrity are adapter duties.
pub trait FileTransferAdapter: Send + Sync {
    /// Prepare a temporary upload destination after validating allowed roots.
    fn begin_upload(
        &self,
        transfer: TransferId,
        path: &str,
    ) -> PortFuture<'_, Result<(), PortError>>;

    /// Verify declared length and digest, then atomically publish content.
    fn publish_upload(
        &self,
        transfer: TransferId,
        digest: [u8; 32],
    ) -> PortFuture<'_, Result<(), PortError>>;

    /// Abort and remove only the temporary file owned by the transfer.
    fn abort(&self, transfer: TransferId) -> PortFuture<'_, Result<(), PortError>>;
}

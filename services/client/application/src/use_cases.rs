//! Coordinate verified OS events with compare-and-swap state persistence.

use crate::{
    error::ApplicationError,
    ports::{SessionStore, TransferStore},
};
use rdc_client_domain::{
    ids::{SessionId, TransferId},
    terminal::TerminalSession,
    transfer::Transfer,
};

/// Manage terminal state after trusted OS events, without spawning a process.
pub struct SessionTracking<'a> {
    /// Session persistence adapter.
    pub sessions: &'a dyn SessionStore,
}

impl SessionTracking<'_> {
    /// Persist successful OS startup.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub async fn started(&self, id: SessionId) -> Result<TerminalSession, ApplicationError> {
        let previous = self
            .sessions
            .get(id)
            .await?
            .ok_or(ApplicationError::NotFound)?;
        let mut updated = previous.clone();
        updated.started()?;
        self.sessions
            .compare_and_swap(previous, updated.clone())
            .await?;
        Ok(updated)
    }

    /// Persist a contiguous OS output range; duplicate ranges are no-ops.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub async fn append_output(
        &self,
        id: SessionId,
        offset: u64,
        len: u64,
    ) -> Result<TerminalSession, ApplicationError> {
        let previous = self
            .sessions
            .get(id)
            .await?
            .ok_or(ApplicationError::NotFound)?;
        let mut updated = previous.clone();
        if updated.record_output(offset, len)? {
            self.sessions
                .compare_and_swap(previous, updated.clone())
                .await?;
        }
        Ok(updated)
    }

    /// Persist a real process exit while allowing any remaining output to drain.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub async fn exited(
        &self,
        id: SessionId,
        exit_code: i32,
    ) -> Result<TerminalSession, ApplicationError> {
        let previous = self
            .sessions
            .get(id)
            .await?
            .ok_or(ApplicationError::NotFound)?;
        let mut updated = previous.clone();
        updated.exit(exit_code)?;
        self.sessions
            .compare_and_swap(previous, updated.clone())
            .await?;
        Ok(updated)
    }
}

/// Track progress after file I/O acknowledgements validated by outer adapters.
pub struct TransferTracking<'a> {
    /// Transfer state repository.
    pub transfers: &'a dyn TransferStore,
}

impl TransferTracking<'_> {
    /// Record start of an authorized transfer, not a filesystem operation.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub async fn started(&self, id: TransferId) -> Result<Transfer, ApplicationError> {
        let previous = self
            .transfers
            .get(id)
            .await?
            .ok_or(ApplicationError::NotFound)?;
        let mut updated = previous.clone();
        updated.start()?;
        self.transfers
            .compare_and_swap(previous, updated.clone())
            .await?;
        Ok(updated)
    }

    /// Record a byte acknowledgement with replay-safe contiguous progress.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub async fn acknowledged(
        &self,
        id: TransferId,
        offset: u64,
        len: u64,
    ) -> Result<Transfer, ApplicationError> {
        let previous = self
            .transfers
            .get(id)
            .await?
            .ok_or(ApplicationError::NotFound)?;
        let mut updated = previous.clone();
        if updated.acknowledge(offset, len)? {
            self.transfers
                .compare_and_swap(previous, updated.clone())
                .await?;
        }
        Ok(updated)
    }
}

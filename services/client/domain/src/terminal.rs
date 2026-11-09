//! Terminal session identity, lifecycle and output-cursor invariants.

use crate::{
    error::DomainError,
    ids::{BootId, DeviceId, SessionId},
};

/// Device terminal state independent of OS process IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionStatus {
    /// Created but not yet confirmed running by the OS.
    Starting,
    /// Active process session.
    Running,
    /// Process exited; buffered output may still be drained.
    Exited(i32),
    /// Explicitly terminated; process reaping is an adapter responsibility.
    Terminated,
}

/// Terminal session scoped to a device and client boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalSession {
    id: SessionId,
    device: DeviceId,
    boot: BootId,
    status: SessionStatus,
    output_cursor: u64,
}

impl TerminalSession {
    /// Prepare a session without executing a command.
    #[must_use]
    pub const fn starting(id: SessionId, device: DeviceId, boot: BootId) -> Self {
        Self {
            id,
            device,
            boot,
            status: SessionStatus::Starting,
            output_cursor: 0,
        }
    }

    /// Session ID distinct from the OS PID.
    #[must_use]
    pub const fn id(&self) -> SessionId {
        self.id
    }

    /// Owning device.
    #[must_use]
    pub const fn device(&self) -> DeviceId {
        self.device
    }

    /// Owning boot incarnation.
    #[must_use]
    pub const fn boot(&self) -> BootId {
        self.boot
    }

    /// State of the process.
    #[must_use]
    pub const fn status(&self) -> SessionStatus {
        self.status
    }

    /// Next byte cursor in the retained output stream.
    #[must_use]
    pub const fn output_cursor(&self) -> u64 {
        self.output_cursor
    }

    /// Record OS confirmation of process startup.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn started(&mut self) -> Result<(), DomainError> {
        if self.status != SessionStatus::Starting {
            return Err(DomainError::InvalidTransition);
        }
        self.status = SessionStatus::Running;
        Ok(())
    }

    /// Advance contiguous output, allowing identical retransmitted ranges.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn record_output(&mut self, offset: u64, len: u64) -> Result<bool, DomainError> {
        let end = offset
            .checked_add(len)
            .ok_or(DomainError::InvalidProgress)?;
        if len == 0 {
            return Err(DomainError::InvalidProgress);
        }
        if offset < self.output_cursor && end <= self.output_cursor {
            return Ok(false);
        }
        if !matches!(
            self.status,
            SessionStatus::Running | SessionStatus::Exited(_)
        ) {
            return Err(DomainError::InvalidTransition);
        }
        if offset != self.output_cursor {
            return Err(DomainError::InvalidProgress);
        }
        self.output_cursor = end;
        Ok(true)
    }

    /// Record an actual OS exit, not merely a network disconnection.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn exit(&mut self, code: i32) -> Result<(), DomainError> {
        if self.status != SessionStatus::Running {
            return Err(DomainError::InvalidTransition);
        }
        self.status = SessionStatus::Exited(code);
        Ok(())
    }

    /// Record successful OS termination and process reaping.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn terminated(&mut self) -> Result<(), DomainError> {
        if self.status != SessionStatus::Running {
            return Err(DomainError::InvalidTransition);
        }
        self.status = SessionStatus::Terminated;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn output_cursor_is_contiguous_even_after_exit() {
        let mut session = TerminalSession::starting(
            SessionId::from_uuid(Uuid::from_u128(1)),
            DeviceId::from_uuid(Uuid::from_u128(2)),
            BootId::from_uuid(Uuid::from_u128(3)),
        );
        assert_eq!(session.started(), Ok(()));
        assert_eq!(session.record_output(0, 4), Ok(true));
        assert_eq!(session.record_output(0, 4), Ok(false));
        assert_eq!(
            session.record_output(5, 1),
            Err(DomainError::InvalidProgress)
        );
        assert_eq!(session.exit(0), Ok(()));
        assert_eq!(session.record_output(4, 2), Ok(true));
        assert_eq!(session.output_cursor(), 6);
        assert_eq!(session.started(), Err(DomainError::InvalidTransition));
    }
}

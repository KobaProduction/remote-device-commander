//! Durable operation lifecycle; delivery is not execution success.

use crate::{
    device::Capability,
    error::DomainError,
    ids::{DeviceId, OperationId},
};

/// Terminal and file operations in the first functional slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationKind {
    /// Start a terminal session.
    StartTerminal,
    /// Write terminal input.
    WriteTerminal,
    /// Read terminal output.
    ReadTerminal,
    /// Terminate a session.
    StopTerminal,
    /// Transfer a file to the device.
    UploadFile,
    /// Transfer a file from the device.
    DownloadFile,
}

impl OperationKind {
    /// Permission required for this operation.
    #[must_use]
    pub const fn capability(self) -> Capability {
        match self {
            Self::StartTerminal | Self::WriteTerminal | Self::ReadTerminal | Self::StopTerminal => {
                Capability::Terminal
            }
            Self::UploadFile | Self::DownloadFile => Capability::Files,
        }
    }
}

/// State recorded before and after authenticated delivery and execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationStatus {
    /// Accepted for durable scheduling, not yet delivered.
    Queued,
    /// Device acknowledged acceptance, not completion.
    Accepted,
    /// Device reported successful execution.
    Succeeded,
    /// Device reported execution failure.
    Failed,
    /// Outcome is unknown after a failure or crash; unsafe to blindly repeat.
    Indeterminate,
}

/// Execution outcome, distinct from transport acceptance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationOutcome {
    /// Completed successfully.
    Succeeded,
    /// Execution failed.
    Failed,
}

/// Persistable operation with a boundary-computed request fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation {
    id: OperationId,
    device: DeviceId,
    kind: OperationKind,
    request_digest: [u8; 32],
    status: OperationStatus,
}

impl Operation {
    /// Queue one logical request. Digest binds ID to canonical request details.
    #[must_use]
    pub const fn queued(
        id: OperationId,
        device: DeviceId,
        kind: OperationKind,
        request_digest: [u8; 32],
    ) -> Self {
        Self {
            id,
            device,
            kind,
            request_digest,
            status: OperationStatus::Queued,
        }
    }

    /// Unique operation ID.
    #[must_use]
    pub const fn id(&self) -> OperationId {
        self.id
    }

    /// Target device.
    #[must_use]
    pub const fn device(&self) -> DeviceId {
        self.device
    }

    /// Requested operation kind.
    #[must_use]
    pub const fn kind(&self) -> OperationKind {
        self.kind
    }

    /// Current durable lifecycle state.
    #[must_use]
    pub const fn status(&self) -> OperationStatus {
        self.status
    }

    /// Check whether a reused operation ID identifies the exact same request.
    #[must_use]
    pub fn matches_request(&self, other: &Self) -> bool {
        self.id == other.id
            && self.device == other.device
            && self.kind == other.kind
            && self.request_digest == other.request_digest
    }

    /// Record the device's acceptance; this does not establish completion.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn accept(&mut self) -> Result<bool, DomainError> {
        match self.status {
            OperationStatus::Queued => {
                self.status = OperationStatus::Accepted;
                Ok(true)
            }
            OperationStatus::Accepted => Ok(false),
            _ => Err(DomainError::InvalidTransition),
        }
    }

    /// Record a verified execution result, idempotently.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn finish(&mut self, outcome: OperationOutcome) -> Result<bool, DomainError> {
        let target = match outcome {
            OperationOutcome::Succeeded => OperationStatus::Succeeded,
            OperationOutcome::Failed => OperationStatus::Failed,
        };
        if self.status == target {
            return Ok(false);
        }
        if self.status != OperationStatus::Accepted {
            return Err(DomainError::InvalidTransition);
        }
        self.status = target;
        Ok(true)
    }

    /// Preserve uncertainty rather than automatically retrying an external effect.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn mark_indeterminate(&mut self) -> Result<bool, DomainError> {
        match self.status {
            OperationStatus::Queued | OperationStatus::Accepted => {
                self.status = OperationStatus::Indeterminate;
                Ok(true)
            }
            OperationStatus::Indeterminate => Ok(false),
            _ => Err(DomainError::InvalidTransition),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn acceptance_is_distinct_from_success_and_indeterminate_is_terminal() {
        let mut op = Operation::queued(
            OperationId::from_uuid(Uuid::from_u128(1)),
            DeviceId::from_uuid(Uuid::from_u128(2)),
            OperationKind::StartTerminal,
            [1; 32],
        );
        assert_eq!(
            op.finish(OperationOutcome::Succeeded),
            Err(DomainError::InvalidTransition)
        );
        assert_eq!(op.accept(), Ok(true));
        assert_eq!(op.status(), OperationStatus::Accepted);
        assert_eq!(op.mark_indeterminate(), Ok(true));
        assert_eq!(op.accept(), Err(DomainError::InvalidTransition));
        assert_eq!(
            op.finish(OperationOutcome::Succeeded),
            Err(DomainError::InvalidTransition)
        );
    }

    #[test]
    fn equal_operation_id_must_bind_to_equal_request() {
        let id = OperationId::from_uuid(Uuid::from_u128(1));
        let device = DeviceId::from_uuid(Uuid::from_u128(2));
        let a = Operation::queued(id, device, OperationKind::StartTerminal, [1; 32]);
        let b = Operation::queued(id, device, OperationKind::StartTerminal, [2; 32]);
        assert!(!a.matches_request(&b));
    }
}

//! Device-side contiguous transfer state, not file I/O.

use crate::{error::DomainError, ids::TransferId};

/// File transfer lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferStatus {
    /// No file operation has begun.
    Prepared,
    /// Approved file operation has begun.
    Active,
    /// Contiguous transfer reached its declared length.
    Completed,
    /// Transfer was explicitly cancelled.
    Cancelled,
}

/// Local transfer progress with bounded byte acknowledgements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transfer {
    id: TransferId,
    length: u64,
    offset: u64,
    status: TransferStatus,
}

impl Transfer {
    /// Prepare transfer metadata, without touching disk.
    #[must_use]
    pub const fn prepared(id: TransferId, length: u64) -> Self {
        Self {
            id,
            length,
            offset: 0,
            status: TransferStatus::Prepared,
        }
    }

    /// Transfer ID.
    #[must_use]
    pub const fn id(&self) -> TransferId {
        self.id
    }

    /// Contiguous acknowledged offset.
    #[must_use]
    pub const fn offset(&self) -> u64 {
        self.offset
    }

    /// Declared total byte length.
    #[must_use]
    pub const fn length(&self) -> u64 {
        self.length
    }

    /// Current transfer state.
    #[must_use]
    pub const fn status(&self) -> TransferStatus {
        self.status
    }

    /// Begin transfer, treating an empty transfer as complete.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn start(&mut self) -> Result<(), DomainError> {
        if self.status != TransferStatus::Prepared {
            return Err(DomainError::InvalidTransition);
        }
        self.status = if self.length == 0 {
            TransferStatus::Completed
        } else {
            TransferStatus::Active
        };
        Ok(())
    }

    /// Acknowledge a nonoverlapping chunk, or a fully repeated chunk.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn acknowledge(&mut self, offset: u64, size: u64) -> Result<bool, DomainError> {
        let end = offset
            .checked_add(size)
            .ok_or(DomainError::InvalidProgress)?;
        if size == 0 || end > self.length {
            return Err(DomainError::InvalidProgress);
        }
        if offset < self.offset && end <= self.offset {
            return Ok(false);
        }
        if self.status != TransferStatus::Active {
            return Err(DomainError::InvalidTransition);
        }
        if offset != self.offset {
            return Err(DomainError::InvalidProgress);
        }
        self.offset = end;
        if end == self.length {
            self.status = TransferStatus::Completed;
        }
        Ok(true)
    }

    /// Stop a prepared or active transfer.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn cancel(&mut self) -> Result<(), DomainError> {
        if !matches!(
            self.status,
            TransferStatus::Prepared | TransferStatus::Active
        ) {
            return Err(DomainError::InvalidTransition);
        }
        self.status = TransferStatus::Cancelled;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;
    #[test]
    fn transfer_resume_rejects_gaps_and_overlaps() {
        let mut t = Transfer::prepared(TransferId::from_uuid(Uuid::from_u128(1)), 8);
        assert_eq!(t.start(), Ok(()));
        assert_eq!(t.acknowledge(0, 4), Ok(true));
        assert_eq!(t.acknowledge(0, 4), Ok(false));
        assert_eq!(t.acknowledge(2, 4), Err(DomainError::InvalidProgress));
        assert_eq!(t.acknowledge(4, 4), Ok(true));
        assert_eq!(t.status(), TransferStatus::Completed);
    }
}

//! Bounded transfer acknowledgment, independent of OS paths and wire chunks.

use crate::{
    error::DomainError,
    ids::{DeviceId, TransferId},
};

/// Direction relative to the managed device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferDirection {
    /// Upload to the device.
    ToDevice,
    /// Download from the device.
    FromDevice,
}

/// File transfer lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferStatus {
    /// Awaiting authorized start.
    Pending,
    /// Bytes can be acknowledged.
    Active,
    /// All expected bytes acknowledged.
    Completed,
    /// Transfer cancelled or expired.
    Aborted,
}

/// Transfer metadata; content, paths and file handles remain outside the domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transfer {
    id: TransferId,
    device: DeviceId,
    direction: TransferDirection,
    size: u64,
    acknowledged: u64,
    status: TransferStatus,
}

impl Transfer {
    /// Define one transfer; zero-byte transfers are valid.
    #[must_use]
    pub const fn pending(
        id: TransferId,
        device: DeviceId,
        direction: TransferDirection,
        size: u64,
    ) -> Self {
        Self {
            id,
            device,
            direction,
            size,
            acknowledged: 0,
            status: TransferStatus::Pending,
        }
    }

    /// Transfer identity.
    #[must_use]
    pub const fn id(&self) -> TransferId {
        self.id
    }

    /// Target device.
    #[must_use]
    pub const fn device(&self) -> DeviceId {
        self.device
    }

    /// Direction relative to the device.
    #[must_use]
    pub const fn direction(&self) -> TransferDirection {
        self.direction
    }

    /// Expected size in bytes.
    #[must_use]
    pub const fn size(&self) -> u64 {
        self.size
    }

    /// Contiguous acknowledged byte count.
    #[must_use]
    pub const fn acknowledged(&self) -> u64 {
        self.acknowledged
    }

    /// Lifecycle status.
    #[must_use]
    pub const fn status(&self) -> TransferStatus {
        self.status
    }

    /// Begin transfer; zero-byte files complete immediately.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn begin(&mut self) -> Result<(), DomainError> {
        if self.status != TransferStatus::Pending {
            return Err(DomainError::InvalidTransition);
        }
        self.status = if self.size == 0 {
            TransferStatus::Completed
        } else {
            TransferStatus::Active
        };
        Ok(())
    }

    /// Acknowledge a contiguous range. Identical already-acknowledged ranges are replay-safe.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn acknowledge(&mut self, offset: u64, length: u64) -> Result<bool, DomainError> {
        let end = offset
            .checked_add(length)
            .ok_or(DomainError::InvalidProgress)?;
        if length == 0 || end > self.size {
            return Err(DomainError::InvalidProgress);
        }
        if offset < self.acknowledged && end <= self.acknowledged {
            return Ok(false);
        }
        if self.status != TransferStatus::Active {
            return Err(DomainError::InvalidTransition);
        }
        if offset != self.acknowledged {
            return Err(DomainError::InvalidProgress);
        }
        self.acknowledged = end;
        if end == self.size {
            self.status = TransferStatus::Completed;
        }
        Ok(true)
    }

    /// Abort an incomplete transfer; completed transfers remain immutable.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn abort(&mut self) -> Result<(), DomainError> {
        match self.status {
            TransferStatus::Pending | TransferStatus::Active => {
                self.status = TransferStatus::Aborted;
                Ok(())
            }
            _ => Err(DomainError::InvalidTransition),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;
    #[test]
    fn acknowledgements_are_contiguous_and_bounded() {
        let mut t = Transfer::pending(
            TransferId::from_uuid(Uuid::from_u128(1)),
            DeviceId::from_uuid(Uuid::from_u128(2)),
            TransferDirection::ToDevice,
            10,
        );
        assert_eq!(t.begin(), Ok(()));
        assert_eq!(t.acknowledge(5, 1), Err(DomainError::InvalidProgress));
        assert_eq!(t.acknowledge(0, 5), Ok(true));
        assert_eq!(t.acknowledge(0, 5), Ok(false));
        assert_eq!(t.acknowledge(4, 2), Err(DomainError::InvalidProgress));
        assert_eq!(t.acknowledge(5, 5), Ok(true));
        assert_eq!(t.status(), TransferStatus::Completed);
        assert_eq!(t.acknowledge(10, 1), Err(DomainError::InvalidProgress));
    }
}

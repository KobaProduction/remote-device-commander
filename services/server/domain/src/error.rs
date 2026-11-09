//! Stable errors for domain decisions, without localized presentation text.

use std::{error::Error, fmt};

/// A violated domain invariant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DomainError {
    /// Required identity or descriptive value is blank.
    EmptyValue,
    /// Value violates length or character constraints.
    InvalidValue,
    /// Requested lifecycle transition is not allowed.
    InvalidTransition,
    /// Explicit caller-to-device permission is missing.
    AccessDenied,
    /// Device has not been approved or was revoked.
    DeviceNotApproved,
    /// Requested capability was not advertised.
    CapabilityUnavailable,
    /// Progress offset, size, or ordering is invalid.
    InvalidProgress,
    /// An operation identifier was reused for a different request.
    OperationConflict,
}

impl DomainError {
    /// Stable machine-readable code (independent of localization).
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::EmptyValue => "empty_value",
            Self::InvalidValue => "invalid_value",
            Self::InvalidTransition => "invalid_transition",
            Self::AccessDenied => "access_denied",
            Self::DeviceNotApproved => "device_not_approved",
            Self::CapabilityUnavailable => "capability_unavailable",
            Self::InvalidProgress => "invalid_progress",
            Self::OperationConflict => "operation_conflict",
        }
    }
}

impl fmt::Display for DomainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl Error for DomainError {}

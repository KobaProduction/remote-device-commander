//! Distinguish domain rejection from infrastructure failures.

use rdc_server_domain::error::DomainError;
use std::{error::Error, fmt};

/// A failure at an application-owned infrastructure port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortError {
    /// Persistence or identity provider is unavailable.
    Unavailable,
    /// Optimistic concurrency or unique-ID conflict.
    Conflict,
}

/// Application result classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplicationError {
    /// A domain invariant was rejected.
    Domain(DomainError),
    /// Caller's requested target was not found.
    NotFound,
    /// Insufficient explicit administrative permission.
    PermissionDenied,
    /// An external port failed.
    Port(PortError),
}

impl ApplicationError {
    /// Stable application error code for transport mapping.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Domain(error) => error.code(),
            Self::NotFound => "not_found",
            Self::PermissionDenied => "permission_denied",
            Self::Port(PortError::Unavailable) => "unavailable",
            Self::Port(PortError::Conflict) => "concurrent_conflict",
        }
    }
}

impl fmt::Display for ApplicationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}
impl Error for ApplicationError {}
impl From<DomainError> for ApplicationError {
    fn from(value: DomainError) -> Self {
        Self::Domain(value)
    }
}
impl From<PortError> for ApplicationError {
    fn from(value: PortError) -> Self {
        Self::Port(value)
    }
}

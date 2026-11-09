//! Client application errors.

use rdc_client_domain::error::DomainError;
use std::{error::Error, fmt};

/// Error from an OS or state-storage adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortError {
    /// Port could not complete the requested operation.
    Unavailable,
    /// State changed concurrently; caller must reconcile it.
    Conflict,
}

/// Error at the client application layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplicationError {
    /// Domain rejected a lifecycle transition.
    Domain(DomainError),
    /// Session or transfer was not found.
    NotFound,
    /// Client device storage or OS adapter failed.
    Port(PortError),
}

impl ApplicationError {
    /// Stable code for future wire translation.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Domain(error) => error.code(),
            Self::NotFound => "not_found",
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
    fn from(error: DomainError) -> Self {
        Self::Domain(error)
    }
}
impl From<PortError> for ApplicationError {
    fn from(error: PortError) -> Self {
        Self::Port(error)
    }
}

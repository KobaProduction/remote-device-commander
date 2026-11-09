//! Stable device domain errors.

use std::{error::Error, fmt};

/// A rejected lifecycle or progress transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DomainError {
    /// Current state does not permit this transition.
    InvalidTransition,
    /// Cursor/offset is out of order or out of bounds.
    InvalidProgress,
    /// Requested capability has not been negotiated.
    CapabilityUnavailable,
}

impl DomainError {
    /// Stable machine code.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidTransition => "invalid_transition",
            Self::InvalidProgress => "invalid_progress",
            Self::CapabilityUnavailable => "capability_unavailable",
        }
    }
}

impl fmt::Display for DomainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}
impl Error for DomainError {}

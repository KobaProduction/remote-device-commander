//! Validated human-facing labels shared by server registry entities.

use crate::error::DomainError;

/// Printable, bounded display label; never used as an authentication identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label(String);

impl Label {
    /// Validate a label without silently changing its identity semantics.
    ///
    /// # Errors
    /// Returns a domain error on empty, oversized or control-containing labels.
    pub fn new(value: &str) -> Result<Self, DomainError> {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Err(DomainError::EmptyValue);
        }
        if trimmed.len() > 128 || trimmed.chars().any(char::is_control) {
            return Err(DomainError::InvalidValue);
        }
        Ok(Self(trimmed.to_owned()))
    }

    /// Read the validated display text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

//! Named device groups; group grants will require explicit policy evaluation.

use crate::{
    error::DomainError,
    ids::{DeviceId, GroupId},
    label::Label,
};
use std::collections::BTreeSet;

/// Operator-managed device group for registry organization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceGroup {
    id: GroupId,
    label: Label,
    members: BTreeSet<DeviceId>,
}

impl DeviceGroup {
    /// Create an empty device group with a validated display label.
    ///
    /// # Errors
    /// Returns an error when the supplied label is invalid.
    pub fn new(id: GroupId, label: &str) -> Result<Self, DomainError> {
        Ok(Self {
            id,
            label: Label::new(label)?,
            members: BTreeSet::new(),
        })
    }

    /// Stable UUID-backed group identifier.
    #[must_use]
    pub const fn id(&self) -> GroupId {
        self.id
    }

    /// Operator-readable group name.
    #[must_use]
    pub fn label(&self) -> &str {
        self.label.as_str()
    }

    /// Read group membership without exposing a mutable collection.
    #[must_use]
    pub fn members(&self) -> &BTreeSet<DeviceId> {
        &self.members
    }

    /// Add a device, returning false if already present.
    pub fn add(&mut self, id: DeviceId) -> bool {
        self.members.insert(id)
    }

    /// Remove a device, returning false if absent.
    pub fn remove(&mut self, id: DeviceId) -> bool {
        self.members.remove(&id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn group_membership_is_set_based_and_non_authoritative() {
        let mut group = DeviceGroup::new(GroupId::from_uuid(Uuid::from_u128(1)), "lab")
            .unwrap_or_else(|e| panic!("{e}"));
        let device = DeviceId::from_uuid(Uuid::from_u128(2));
        assert!(group.add(device));
        assert!(!group.add(device));
        assert_eq!(group.members().len(), 1);
        assert!(group.remove(device));
        assert!(!group.remove(device));
    }
}

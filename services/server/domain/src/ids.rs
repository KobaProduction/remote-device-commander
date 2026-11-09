//! Distinct UUID-backed identities; external wire identifiers are adapter concerns.

use std::{fmt, str::FromStr};
use uuid::Uuid;

macro_rules! identifier {
    ($name:ident, $description:literal) => {
        #[doc = $description]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(Uuid);

        impl $name {
            /// Construct from a validated UUID supplied by an outer boundary.
            #[must_use]
            pub const fn from_uuid(id: Uuid) -> Self {
                Self(id)
            }

            /// Access the canonical UUID without changing identity semantics.
            #[must_use]
            pub const fn as_uuid(self) -> Uuid {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }

        impl FromStr for $name {
            type Err = uuid::Error;
            fn from_str(value: &str) -> Result<Self, Self::Err> {
                Uuid::parse_str(value).map(Self)
            }
        }
    };
}

identifier!(DeviceId, "Persistent identity of an enrolled device.");
identifier!(OperationId, "Identity of one idempotent remote operation.");
identifier!(TransferId, "Identity of a bounded file transfer.");
identifier!(GroupId, "Identity of an operator-managed device group.");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_ids_do_not_change_uuid_encoding() {
        let uuid = Uuid::from_u128(42);
        let device = DeviceId::from_uuid(uuid);
        assert_eq!(device.as_uuid(), uuid);
        assert_eq!(device.to_string().parse::<DeviceId>(), Ok(device));
    }
}

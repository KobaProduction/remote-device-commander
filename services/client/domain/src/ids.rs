//! UUID-backed identities distinct from operating-system PIDs.

use std::{fmt, str::FromStr};
use uuid::Uuid;

macro_rules! identifier {
    ($name:ident, $description:literal) => {
        #[doc = $description]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(Uuid);
        impl $name {
            /// Construct from an explicitly supplied UUID.
            #[must_use]
            pub const fn from_uuid(value: Uuid) -> Self {
                Self(value)
            }
            /// Return the underlying UUID for a boundary adapter.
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

identifier!(DeviceId, "Persisted identity of this device.");
identifier!(
    BootId,
    "One client process incarnation, not an operating-system PID."
);
identifier!(
    SessionId,
    "Identity of a terminal session scoped to device and boot."
);
identifier!(TransferId, "Identity of one resumable file transfer.");
identifier!(OperationId, "Identity of one idempotent command.");

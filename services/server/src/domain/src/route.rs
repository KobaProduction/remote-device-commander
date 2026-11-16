//! Distinct server-owned route identity types.
use crate::DomainError;
use uuid::Uuid;
macro_rules! route_uuid {
    ($name:ident,$description:literal) => {
        #[doc=$description]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(Uuid);
        impl $name {
            /// Validates a non-nil identity.
            ///
            /// # Errors
            /// Returns a nil-UUID error for the sentinel.
            pub fn new(value: Uuid) -> Result<Self, DomainError> {
                if value.is_nil() {
                    return Err(DomainError::NilUuid);
                }
                Ok(Self(value))
            }
            /// Returns the UUID value.
            #[must_use]
            pub const fn value(self) -> Uuid {
                self.0
            }
        }
    };
}
route_uuid!(
    DeviceBootUuid,
    "One client process incarnation, invalidated on restart."
);
route_uuid!(ConnectionUuid, "One authenticated server connection.");
route_uuid!(ServerEpochUuid, "One server process epoch.");
route_uuid!(
    TerminalSessionUuid,
    "One explicitly selected terminal session."
);
route_uuid!(OperationUuid, "One accepted operation identity.");
route_uuid!(
    TransferUuid,
    "One independent binary file-transfer session."
);
route_uuid!(ProxySessionUuid, "One authorized loopback HTTP route.");
route_uuid!(
    ProxyStreamUuid,
    "One independent HTTP/SSE request within a proxy route."
);

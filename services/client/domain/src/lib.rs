//! Device-owned identities, route fencing and immutable startup policy.

/// Stable failure categories; transport text never controls decisions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// TLS peer identity or local credentials cannot be verified.
    Unauthenticated,
    /// The authenticated peer has no permitted live connection.
    DeviceUnavailable,
    /// A bounded connection or operation deadline elapsed.
    DeadlineExceeded,
    /// A UUID, bound, cursor or sequence is invalid.
    InvalidArgument,
    /// A message does not belong to the current authenticated route.
    StaleConnection,
    /// Local startup policy disables this capability.
    CapabilityDisabled,
    /// A repeated operation carries different input.
    OperationConflict,
    /// The resource cannot be found in this boot.
    SessionNotFound,
    /// A bounded resource is exhausted.
    ResourceExhausted,
    /// Output was evicted before the requested cursor.
    CursorGap,
    /// A prior external mutation has an unknown outcome.
    OutcomeIndeterminate,
    /// The uploaded bytes do not match the declared SHA256 or size.
    IntegrityMismatch,
    /// A repeated transfer chunk conflicts with already acknowledged bytes.
    TransferConflict,
    /// An internal invariant failed without disclosing sensitive values.
    Internal,
    /// An adapter failed without exposing content or credentials.
    Io,
}

macro_rules! identity {
    ($($name:ident),+ $(,)?) => {$ (
        #[doc = concat!("Non-nil ", stringify!($name), " in network byte order.")]
        #[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Hash)]
        pub struct $name([u8; 16]);
        impl $name {
            /// Validate UUID bytes without accepting the nil identity.
            ///
            /// # Errors
            /// Returns a typed failure for invalid input, denied policy or an unsuccessful adapter operation.
            pub fn new(bytes: [u8; 16]) -> Result<Self, Error> {
                if bytes == [0; 16] { Err(Error::InvalidArgument) } else { Ok(Self(bytes)) }
            }
            /// Return the UUID network bytes at an adapter boundary.
            #[must_use]
            pub const fn bytes(self) -> [u8; 16] { self.0 }
        }
    )+};
}
identity!(
    DeviceUuid,
    BootUuid,
    ConnectionUuid,
    ServerEpochUuid,
    OperationUuid,
    TerminalSessionUuid,
    TransferUuid,
    SearchUuid,
    ProxySessionUuid,
    ReaderUuid
);

/// The complete authenticated route identity. Matching only generation is unsafe.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RouteFence {
    /// Enrolled device identity.
    pub device_uuid: DeviceUuid,
    /// Current client process incarnation.
    pub boot_uuid: BootUuid,
    /// Current outbound connection.
    pub connection_uuid: ConnectionUuid,
    /// Authenticated server incarnation.
    pub server_epoch_uuid: ServerEpochUuid,
    /// Serialized per-device connection generation, starting at one.
    pub generation: u64,
}

impl RouteFence {
    /// Reject any message that does not match every active route field.
    ///
    /// # Errors
    /// Returns a typed failure for invalid input, denied policy or an unsuccessful adapter operation.
    pub fn require_current(self, incoming: Self) -> Result<(), Error> {
        if self.generation > 0 && self == incoming {
            Ok(())
        } else {
            Err(Error::StaleConnection)
        }
    }
}

/// Startup-only effective proxy enablement; no remotely mutable toggle exists.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ProxyPolicy(bool);

impl ProxyPolicy {
    /// Both compiled support and explicit startup opt-in are required.
    #[must_use]
    pub const fn at_startup(compiled: bool, opted_in: bool) -> Self {
        Self(compiled && opted_in)
    }
    /// Effective advertised capability of this process incarnation.
    #[must_use]
    pub const fn enabled(self) -> bool {
        self.0
    }
    /// Enforce local policy immediately before invoking the loopback port.
    ///
    /// # Errors
    /// Returns a typed failure for invalid input, denied policy or an unsuccessful adapter operation.
    pub fn authorize(self) -> Result<(), Error> {
        if self.enabled() {
            Ok(())
        } else {
            Err(Error::CapabilityDisabled)
        }
    }
}

/// Explicit literal loopback target; hostnames and arbitrary URLs cannot enter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoopbackAddress {
    /// The literal address 127.0.0.1.
    Ipv4,
    /// The literal address `::1`.
    Ipv6,
}

/// A chosen loopback port. Zero never means a network scan or default port.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LoopbackTarget {
    /// Literal address family.
    pub address: LoopbackAddress,
    /// Nonzero TCP port.
    pub port: std::num::NonZeroU16,
}

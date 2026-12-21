//! Compile-time disabled HTTP proxy: no local networking implementation
//! or Hyper dependencies are required for a WSS-only embedded client.
use crate::wire;
use remote_device_commander_domain::Error;

/// This binary contains no loopback HTTP transport or server-side proxy.
pub struct ProxyRoutes;

impl ProxyRoutes {
    /// Explicitly refuse all local proxy activation in this build.
    #[must_use]
    pub const fn new(_enabled: bool) -> Self {
        Self
    }

    /// A no-op because this build has no proxy routes.
    pub const fn reset_routes(&mut self) {}

    /// This binary cannot register or enumerate HTTP proxy routes.
    ///
    /// # Errors
    /// Always returns the compile-time disabled capability.
    pub fn list(&self) -> Result<Vec<wire::ProxySession>, Error> {
        Err(Error::CapabilityDisabled)
    }
}

/// An HTTP proxy command cannot be executed in this binary.
///
/// # Errors
/// Always returns the compile-time disabled capability.
pub fn dispatch(
    _routes: &mut ProxyRoutes,
    _envelope: wire::Envelope,
) -> Result<wire::Envelope, Error> {
    Err(Error::CapabilityDisabled)
}

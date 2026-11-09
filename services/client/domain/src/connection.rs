//! Negotiated connectivity and application protocol availability.

use crate::error::DomainError;
use std::collections::BTreeSet;

/// Transport chosen by the runtime connection adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// Bidirectional gRPC.
    Grpc,
    /// Binary WebSocket with Protobuf.
    WebSocket,
}

/// Capabilities negotiated from both peers, never inferred from the OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Capability {
    /// Terminal execution.
    Terminal,
    /// Bounded file transfer.
    Files,
}

/// Local authenticated connection lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionStatus {
    /// No live device channel.
    Disconnected,
    /// Transport handshake and server verification in progress.
    Connecting,
    /// Handshake validated and capabilities negotiated.
    Connected,
}

/// Connection state independent of any transport SDK.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    status: ConnectionStatus,
    transport: Option<Transport>,
    capabilities: BTreeSet<Capability>,
}

impl Connection {
    /// Construct a disconnected connection.
    #[must_use]
    pub fn disconnected() -> Self {
        Self {
            status: ConnectionStatus::Disconnected,
            transport: None,
            capabilities: BTreeSet::new(),
        }
    }

    /// Current connectivity state.
    #[must_use]
    pub const fn status(&self) -> ConnectionStatus {
        self.status
    }

    /// Selected transport when connected.
    #[must_use]
    pub const fn transport(&self) -> Option<Transport> {
        self.transport
    }

    /// Begin a new verified connection attempt.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn begin(&mut self) -> Result<(), DomainError> {
        if self.status != ConnectionStatus::Disconnected {
            return Err(DomainError::InvalidTransition);
        }
        self.status = ConnectionStatus::Connecting;
        Ok(())
    }

    /// Complete authenticated handshake and capability negotiation.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn connected(
        &mut self,
        transport: Transport,
        capabilities: BTreeSet<Capability>,
    ) -> Result<(), DomainError> {
        if self.status != ConnectionStatus::Connecting {
            return Err(DomainError::InvalidTransition);
        }
        self.transport = Some(transport);
        self.capabilities = capabilities;
        self.status = ConnectionStatus::Connected;
        Ok(())
    }

    /// Forget capabilities on disconnect; reconnect must negotiate again.
    pub fn disconnect(&mut self) {
        self.status = ConnectionStatus::Disconnected;
        self.transport = None;
        self.capabilities.clear();
    }

    /// Reject operations outside the negotiated capability set.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub fn require(&self, capability: Capability) -> Result<(), DomainError> {
        if self.status != ConnectionStatus::Connected {
            return Err(DomainError::InvalidTransition);
        }
        if !self.capabilities.contains(&capability) {
            return Err(DomainError::CapabilityUnavailable);
        }
        Ok(())
    }
}

impl Default for Connection {
    fn default() -> Self {
        Self::disconnected()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disconnect_forgets_capabilities() {
        let mut connection = Connection::disconnected();
        assert_eq!(connection.begin(), Ok(()));
        assert_eq!(
            connection.connected(Transport::Grpc, BTreeSet::from([Capability::Terminal])),
            Ok(())
        );
        assert_eq!(connection.require(Capability::Terminal), Ok(()));
        connection.disconnect();
        assert_eq!(
            connection.require(Capability::Terminal),
            Err(DomainError::InvalidTransition)
        );
    }
}

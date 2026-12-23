//! Inventory use cases and typed infrastructure ports.
pub mod activity;
pub mod control;
pub mod data_channel;
pub mod files;
pub mod pairing;
pub mod proxy;
pub mod registry;
pub mod routing;
pub mod terminals;
use rdc_server_domain::{
    DeviceRegistration, DeviceUuid, EnrollmentStatus, GrantIncarnation, PrincipalRef,
};
use std::{future::Future, pin::Pin, sync::Arc};

/// A bounded infrastructure operation.
pub type PortFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, UseCaseError>> + Send + 'a>>;

/// Stable application failure categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UseCaseError {
    /// Invalid pagination or input.
    InvalidInput,
    /// Missing and inaccessible resources share this category.
    NotFound,
    /// A repository or projection is unavailable.
    Unavailable,
}

/// Registry metadata excluding credential material.
#[derive(Debug, Clone)]
pub struct RegisteredDevice {
    /// Registry aggregate.
    pub registration: DeviceRegistration,
    /// Descriptive OS family.
    pub os: OperatingSystem,
    /// Descriptive architecture.
    pub architecture: String,
}

/// Supported descriptive OS families.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperatingSystem {
    /// Windows.
    Windows,
    /// Linux.
    Linux,
    /// Unknown or unclassified.
    Unknown,
}

/// Current negotiated capability availability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Capabilities {
    /// Terminal execution.
    pub terminal: bool,
    /// Filesystem operations.
    pub files: bool,
    /// Startup-enabled loopback proxy.
    pub http_proxy: bool,
}

/// Volatile connection projection; it is not device approval.
#[derive(Debug, Clone, Copy, Default)]
pub struct ConnectionProjection {
    /// Whether the current authenticated route is alive.
    pub online: bool,
    /// Last observation in Unix milliseconds.
    pub last_seen_unix_ms: Option<u64>,
    /// Current server-assigned generation.
    pub generation: Option<u64>,
    /// Negotiated capability availability.
    pub capabilities: Capabilities,
}

/// Inventory result without key material or unrelated metadata.
#[derive(Debug, Clone)]
pub struct DeviceView {
    /// Stable identity.
    pub device_uuid: DeviceUuid,
    /// Descriptive label.
    pub label: String,
    /// Account-specific override, if configured.
    pub alias: Option<String>,
    /// Last authenticated client-reported version.
    pub client_version: Option<String>,
    /// Last authenticated client-reported release channel.
    pub release_channel: Option<String>,
    /// Descriptive OS.
    pub os: OperatingSystem,
    /// Descriptive architecture.
    pub architecture: String,
    /// Approval state.
    pub enrollment_status: EnrollmentStatus,
    /// Whether this account allows device operations.
    pub control_enabled: bool,
    /// Current connection projection.
    pub connection: ConnectionProjection,
}

/// Registry persistence boundary.
pub trait DeviceRegistry: Send + Sync {
    /// Loads one registered device.
    fn get(&self, device_uuid: DeviceUuid) -> PortFuture<'_, Option<RegisteredDevice>>;
    /// Last persisted version and channel of the authenticated client.
    fn client_metadata(
        &self,
        _device: DeviceUuid,
    ) -> PortFuture<'_, (Option<String>, Option<String>)> {
        Box::pin(async { Ok((None, None)) })
    }
    /// Last reported metadata from a proved client connection.
    fn record_client_version<'a>(
        &'a self,
        _device: DeviceUuid,
        _version: &'a str,
        _channel: &'a str,
    ) -> PortFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    /// Per-device terminal capacity, independent of the current account grant.
    fn terminal_limit(&self, _device: DeviceUuid) -> PortFuture<'_, Option<u8>> {
        Box::pin(async { Ok(None) })
    }
    /// Update the device-owned limit; caller authorization belongs to the use case.
    fn set_terminal_limit(&self, _device: DeviceUuid, _limit: u8) -> PortFuture<'_, ()> {
        Box::pin(async { Err(UseCaseError::Unavailable) })
    }
    /// Consume the one allowed control connection of a fresh temporary registration.
    /// Adapters without temporary support fail closed.
    fn claim_temporary(&self, _device: DeviceUuid, _now_ms: u64) -> PortFuture<'_, bool> {
        Box::pin(async { Ok(false) })
    }
    /// Renew only a still-live, already claimed temporary registration.
    fn renew_temporary(&self, _device: DeviceUuid, _now_ms: u64) -> PortFuture<'_, bool> {
        Box::pin(async { Ok(false) })
    }
    /// Retire the temporary registration and its grants; permanent identities are untouched.
    fn retire_temporary(&self, _device: DeviceUuid) -> PortFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

/// Current per-device authorization persistence boundary.
pub trait AccessGrantRepository: Send + Sync {
    /// Number of currently visible device grants for this exact principal.
    fn count_granted<'a>(&'a self, principal: &'a PrincipalRef) -> PortFuture<'a, u64>;
    /// Returns sorted, currently granted identities after the supplied cursor.
    fn granted_after<'a>(
        &'a self,
        principal: &'a PrincipalRef,
        after: Option<DeviceUuid>,
        limit: usize,
    ) -> PortFuture<'a, Vec<DeviceUuid>>;
    /// Returns the active grant's durable incarnation; denied grants return None.
    fn active_incarnation<'a>(
        &'a self,
        principal: &'a PrincipalRef,
        device_uuid: DeviceUuid,
    ) -> PortFuture<'a, Option<GrantIncarnation>>;
    /// Visible grants have an independent control switch.
    fn control_state<'a>(
        &'a self,
        principal: &'a PrincipalRef,
        device: DeviceUuid,
    ) -> PortFuture<'a, Option<bool>> {
        Box::pin(async move { Ok(self.permits(principal, device).await?.then_some(true)) })
    }

    /// Returns an account-specific alias only for an active grant.
    fn alias<'a>(
        &'a self,
        _principal: &'a PrincipalRef,
        _device: DeviceUuid,
    ) -> PortFuture<'a, Option<String>> {
        Box::pin(async { Ok(None) })
    }

    /// Atomically changes an alias for an active account grant.
    fn set_alias<'a>(
        &'a self,
        _principal: &'a PrincipalRef,
        _device: DeviceUuid,
        _alias: &'a str,
    ) -> PortFuture<'a, ()> {
        Box::pin(async { Err(UseCaseError::Unavailable) })
    }

    /// Change control without unlinking or disconnecting the device.
    fn set_control<'a>(
        &'a self,
        _principal: &'a PrincipalRef,
        _device: DeviceUuid,
        _enabled: bool,
    ) -> PortFuture<'a, ()> {
        Box::pin(async { Err(UseCaseError::Unavailable) })
    }

    /// Rechecks current access for ordinary resource reads.
    fn permits<'a>(
        &'a self,
        principal: &'a PrincipalRef,
        device_uuid: DeviceUuid,
    ) -> PortFuture<'a, bool>;
}

/// Current connectivity projections, independently owned from registry state.
pub trait ConnectionDirectory: Send + Sync {
    /// Returns the latest projection, or an offline default.
    fn projection(&self, device_uuid: DeviceUuid) -> PortFuture<'_, ConnectionProjection>;
}

/// Bounded inventory query.
#[derive(Debug, Clone, Copy)]
pub struct InventoryPage {
    /// Requested number of visible devices, 1..=100.
    pub limit: u16,
    /// Last granted device from an opaque presentation cursor.
    pub after: Option<DeviceUuid>,
}
impl InventoryPage {
    /// Validates pagination before any repository work.
    ///
    /// # Errors
    /// Rejects a limit outside 1..=100.
    pub fn new(limit: u16, after: Option<DeviceUuid>) -> Result<Self, UseCaseError> {
        if !(1..=100).contains(&limit) {
            return Err(UseCaseError::InvalidInput);
        }
        Ok(Self { limit, after })
    }
}

/// One bounded authorized inventory response.
#[derive(Debug, Clone)]
pub struct InventoryResult {
    /// Visible records.
    pub items: Vec<DeviceView>,
    /// Continuation selector, encoded opaquely by presentation.
    pub next_after: Option<DeviceUuid>,
}

/// Shared inventory use cases used by HTTP and MCP adapters.
pub struct Inventory {
    registry: Arc<dyn DeviceRegistry>,
    access: Arc<dyn AccessGrantRepository>,
    connections: Arc<dyn ConnectionDirectory>,
}
impl Inventory {
    /// Composes abstract ports.
    #[must_use]
    pub fn new(
        registry: Arc<dyn DeviceRegistry>,
        access: Arc<dyn AccessGrantRepository>,
        connections: Arc<dyn ConnectionDirectory>,
    ) -> Self {
        Self {
            registry,
            access,
            connections,
        }
    }
    /// Lists only currently accessible devices, including offline records.
    ///
    /// # Errors
    /// Returns invalid-input or infrastructure failures.
    pub async fn list(
        &self,
        principal: &PrincipalRef,
        page: InventoryPage,
    ) -> Result<InventoryResult, UseCaseError> {
        let page = InventoryPage::new(page.limit, page.after)?;
        let limit = usize::from(page.limit);
        let granted = self
            .access
            .granted_after(principal, page.after, limit + 1)
            .await?;
        if granted.len() > limit + 1 || granted.windows(2).any(|pair| pair[0] >= pair[1]) {
            return Err(UseCaseError::Unavailable);
        }
        let next_after = if granted.len() > limit {
            granted.get(limit - 1).copied()
        } else {
            None
        };
        let mut items = Vec::with_capacity(limit);
        for device_uuid in granted.into_iter().take(limit) {
            match self.get(principal, device_uuid).await {
                Ok(item) => items.push(item),
                Err(UseCaseError::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(InventoryResult { items, next_after })
    }
    /// Counts all currently granted devices, independently of page size.
    ///
    /// # Errors
    /// Returns unavailable on persistence failure.
    pub async fn count(&self, principal: &PrincipalRef) -> Result<u64, UseCaseError> {
        self.access.count_granted(principal).await
    }

    /// Gets one visible device with masked inaccessible/missing behavior.
    ///
    /// # Errors
    /// Returns masked not-found or infrastructure failures.
    pub async fn get(
        &self,
        principal: &PrincipalRef,
        device_uuid: DeviceUuid,
    ) -> Result<DeviceView, UseCaseError> {
        let control_enabled = self.control_enabled(principal, device_uuid).await?;
        let record = self
            .registry
            .get(device_uuid)
            .await?
            .ok_or(UseCaseError::NotFound)?;
        let mut connection = self.connections.projection(device_uuid).await?;
        if !connection.online || record.registration.status() != EnrollmentStatus::Approved {
            connection.online = false;
            connection.capabilities = Capabilities::default();
            connection.generation = None;
        }
        if !control_enabled {
            connection.capabilities = Capabilities::default();
        }
        let (client_version, release_channel) = self.registry.client_metadata(device_uuid).await?;
        Ok(DeviceView {
            control_enabled,
            device_uuid,
            label: record.registration.label().into(),
            alias: self.access.alias(principal, device_uuid).await?,
            client_version,
            release_channel,
            enrollment_status: record.registration.status(),
            os: record.os,
            architecture: record.architecture,
            connection,
        })
    }

    /// Rename an accessible device for this account only.
    ///
    /// # Errors
    /// Rejects invalid aliases, inaccessible devices and storage failures.
    pub async fn set_alias(
        &self,
        principal: &PrincipalRef,
        device: DeviceUuid,
        alias: &str,
    ) -> Result<(), UseCaseError> {
        self.require_access(principal, device).await?;
        self.access.set_alias(principal, device, alias).await
    }

    /// Read the configured per-device terminal capacity after checking access.
    ///
    /// # Errors
    ///
    /// Returns an access, missing-device, or registry availability error.
    pub async fn terminal_limit(
        &self,
        principal: &PrincipalRef,
        device: DeviceUuid,
    ) -> Result<u8, UseCaseError> {
        self.require_access(principal, device).await?;
        self.registry
            .terminal_limit(device)
            .await?
            .ok_or(UseCaseError::NotFound)
    }

    /// Set per-device terminal capacity from the authorized account cabinet.
    ///
    /// # Errors
    ///
    /// Returns invalid input, access denial, missing device, or storage failure.
    pub async fn set_terminal_limit(
        &self,
        principal: &PrincipalRef,
        device: DeviceUuid,
        limit: u8,
    ) -> Result<(), UseCaseError> {
        if !(1..=10).contains(&limit) {
            return Err(UseCaseError::InvalidInput);
        }
        self.require_access(principal, device).await?;
        self.registry.set_terminal_limit(device, limit).await
    }

    /// Read the account switch independently of connectivity.
    ///
    /// # Errors
    /// Masks absent grants and propagates repository failures.
    pub async fn control_enabled(
        &self,
        principal: &PrincipalRef,
        device: DeviceUuid,
    ) -> Result<bool, UseCaseError> {
        self.access
            .control_state(principal, device)
            .await?
            .ok_or(UseCaseError::NotFound)
    }

    /// Set the account switch from the authenticated management panel.
    ///
    /// # Errors
    /// Masks absent grants and propagates repository failures.
    pub async fn set_control(
        &self,
        principal: &PrincipalRef,
        device: DeviceUuid,
        enabled: bool,
    ) -> Result<(), UseCaseError> {
        self.access.set_control(principal, device, enabled).await
    }

    /// Checks the current caller grant without exposing device metadata.
    ///
    /// # Errors
    /// Masks inaccessible grants and reports repository failure.
    pub async fn require_access(
        &self,
        principal: &PrincipalRef,
        device_uuid: DeviceUuid,
    ) -> Result<(), UseCaseError> {
        if self.control_enabled(principal, device_uuid).await? {
            Ok(())
        } else {
            Err(UseCaseError::NotFound)
        }
    }

    /// Captures the active grant at the beginning of an operation.
    ///
    /// # Errors
    /// Denies absent grants and fails closed on repository errors.
    pub async fn grant_incarnation(
        &self,
        principal: &PrincipalRef,
        device_uuid: DeviceUuid,
    ) -> Result<GrantIncarnation, UseCaseError> {
        self.access
            .active_incarnation(principal, device_uuid)
            .await?
            .ok_or(UseCaseError::NotFound)
    }

    /// Rejects operations authorized by a previous grant incarnation.
    ///
    /// # Errors
    /// Denies missing or changed grants and fails closed on repository errors.
    pub async fn require_incarnation(
        &self,
        principal: &PrincipalRef,
        device_uuid: DeviceUuid,
        expected: GrantIncarnation,
    ) -> Result<(), UseCaseError> {
        if self.grant_incarnation(principal, device_uuid).await? == expected {
            Ok(())
        } else {
            Err(UseCaseError::NotFound)
        }
    }
}

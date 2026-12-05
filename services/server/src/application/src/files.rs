//! Authorized bounded device-file transfer use cases, independent of MCP and wire SDKs.

use crate::{Inventory, routing::ConnectionLease, terminals::CurrentTerminalRoute};
use rdc_server_domain::{DeviceUuid, PrincipalRef};
use std::{future::Future, pin::Pin, sync::Arc};

/// Stable file-transfer failures at the application boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileError {
    /// Malformed or oversized file request.
    InvalidInput,
    /// Missing or ungranted device or transfer.
    NotFound,
    /// No currently authenticated device route.
    DeviceUnavailable,
    /// Files are not negotiated for this device.
    CapabilityDisabled,
    /// Too many concurrent streams or insufficient bounded resources.
    ResourceExhausted,
    /// A mutation may have executed without a final response.
    OutcomeIndeterminate,
    /// The destination exists without overwrite permission, or a transfer conflicts.
    TransferConflict,
    /// The transferred bytes do not match the announced file digest.
    IntegrityMismatch,
    /// Infrastructure or data transport failed.
    Unavailable,
}

impl std::fmt::Display for FileError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}
impl std::error::Error for FileError {}

/// An authenticated, size-limited file result, verified before presentation.
pub struct DownloadedFile {
    /// Actual binary bytes, not base64 encoded.
    pub data: Vec<u8>,
    /// Verified SHA-256 digest.
    pub sha256: [u8; 32],
}

/// Result of a verified, atomically published device upload.
pub struct UploadedFile {
    /// Size of the published device file.
    pub size: u64,
    /// SHA-256 digest verified by the destination client.
    pub sha256: [u8; 32],
}

/// Async typed file-port result.
pub type FileFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, FileError>> + Send + 'a>>;

/// Dispatch file operations through the current control and data channel.
pub trait FileTransferPort: Send + Sync {
    /// Download one bounded file from an authenticated device route.
    fn download<'a>(
        &'a self,
        caller: &'a PrincipalRef,
        route: ConnectionLease,
        path: &'a str,
        maximum_bytes: u64,
    ) -> FileFuture<'a, DownloadedFile>;
    /// Upload bounded bytes and publish only after device-side verification.
    fn upload<'a>(
        &'a self,
        caller: &'a PrincipalRef,
        route: ConnectionLease,
        path: &'a str,
        bytes: Vec<u8>,
        overwrite: bool,
    ) -> FileFuture<'a, UploadedFile>;
}

/// Reuse existing grants and current live route; no new file-role hierarchy.
pub struct FileControl {
    inventory: Arc<Inventory>,
    routes: Arc<dyn CurrentTerminalRoute>,
    files: Arc<dyn FileTransferPort>,
}

impl FileControl {
    /// Compose port-owned device access and transport operations.
    #[must_use]
    pub fn new(
        inventory: Arc<Inventory>,
        routes: Arc<dyn CurrentTerminalRoute>,
        files: Arc<dyn FileTransferPort>,
    ) -> Self {
        Self {
            inventory,
            routes,
            files,
        }
    }

    /// Read a bounded file from the configured device-local root.
    ///
    /// # Errors
    /// Denies ungranted, offline or file-disabled devices and oversized input.
    pub async fn download(
        &self,
        caller: &PrincipalRef,
        device: DeviceUuid,
        path: &str,
        maximum_bytes: u64,
    ) -> Result<DownloadedFile, FileError> {
        if path.is_empty()
            || path.len() > 4096
            || path.contains('\0')
            || !(1..=1_048_576).contains(&maximum_bytes)
        {
            return Err(FileError::InvalidInput);
        }
        let route = self.authorized_route(caller, device).await?;
        self.files
            .download(caller, route, path, maximum_bytes)
            .await
    }

    /// Write bounded binary content to an explicitly selected file path.
    /// The remote OS adapter publishes only after the full SHA-256 check.
    ///
    /// # Errors
    /// Denies ungranted/offline/file-disabled devices, unsafe paths and
    /// oversize payloads before executing any remote file mutation.
    pub async fn upload(
        &self,
        caller: &PrincipalRef,
        device: DeviceUuid,
        path: &str,
        bytes: Vec<u8>,
        overwrite: bool,
    ) -> Result<UploadedFile, FileError> {
        if path.is_empty() || path.len() > 4096 || path.contains('\0') || bytes.len() > 262_144 {
            return Err(FileError::InvalidInput);
        }
        let route = self.authorized_route(caller, device).await?;
        self.files
            .upload(caller, route, path, bytes, overwrite)
            .await
    }

    async fn authorized_route(
        &self,
        caller: &PrincipalRef,
        device: DeviceUuid,
    ) -> Result<ConnectionLease, FileError> {
        let view = self
            .inventory
            .get(caller, device)
            .await
            .map_err(|error| match error {
                crate::UseCaseError::NotFound => FileError::NotFound,
                _ => FileError::Unavailable,
            })?;
        if !view.connection.online {
            return Err(FileError::DeviceUnavailable);
        }
        if !view.connection.capabilities.files {
            return Err(FileError::CapabilityDisabled);
        }
        let route = self
            .routes
            .current(device)
            .await
            .map_err(|_| FileError::Unavailable)?
            .ok_or(FileError::DeviceUnavailable)?;
        if route.device_uuid != device {
            return Err(FileError::Unavailable);
        }
        Ok(route)
    }
}

//! Bounded server-managed file download over authenticated control + data WSS.
//! Authorization is performed by the application before this port is invoked.
use crate::{
    device_gateway::{DeviceCommandGateway, GatewayIssueError},
    device_transport::DataChannelAdmissions,
};
use rdc_protocol_wire::v1;
use rdc_server_application::{
    AccessGrantRepository,
    files::{DownloadedFile, FileError, FileFuture, FileTransferPort, UploadedFile},
    routing::ConnectionLease,
};
use rdc_server_domain::{GrantIncarnation, PrincipalRef};
use sha2::{Digest, Sha256};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

const MAX_CHUNK: usize = 65_536;

/// Dispatches an explicit file command, then streams accepted binary chunks.
pub struct DataDownloadGateway {
    control: Arc<DeviceCommandGateway>,
    data: Arc<DataChannelAdmissions>,
    access: Arc<dyn AccessGrantRepository>,
}

impl DataDownloadGateway {
    /// Compose existing authenticated control and auxiliary-channel ports.
    #[must_use]
    pub fn new(
        control: Arc<DeviceCommandGateway>,
        data: Arc<DataChannelAdmissions>,
        access: Arc<dyn AccessGrantRepository>,
    ) -> Self {
        Self {
            control,
            data,
            access,
        }
    }

    async fn require_incarnation(
        &self,
        caller: &PrincipalRef,
        route: ConnectionLease,
        expected: GrantIncarnation,
    ) -> Result<(), FileError> {
        if self
            .access
            .active_incarnation(caller, route.device_uuid)
            .await
            .map_err(|_| FileError::Unavailable)?
            == Some(expected)
        {
            Ok(())
        } else {
            Err(FileError::NotFound)
        }
    }

    async fn download_owned(
        &self,
        caller: &PrincipalRef,
        route: ConnectionLease,
        path: &str,
        maximum_bytes: u64,
    ) -> Result<DownloadedFile, FileError> {
        let incarnation = self
            .access
            .active_incarnation(caller, route.device_uuid)
            .await
            .map_err(|_| FileError::Unavailable)?
            .ok_or(FileError::NotFound)?;
        let status = self.begin(route, path).await?;
        let transfer = status.transfer_uuid.clone().ok_or(FileError::Unavailable)?;
        let result = self
            .download_started(caller, route, incarnation, status, maximum_bytes)
            .await;
        if result.is_err() {
            if let Ok(id) = uuid::Uuid::from_slice(&transfer.value) {
                self.data.cancel_file(route, id);
            }
            // The device-owned file handle must be released even when the
            // requested output limit rejects the file before any data dial.
            // Cancellation itself is bounded; unknown outcomes are not replayed.
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                self.control.issue(
                    route,
                    v1::command::Action::CancelTransfer(Box::new(v1::CancelTransfer {
                        transfer_uuid: Some(transfer),
                    })),
                ),
            )
            .await;
        }
        result
    }

    async fn download_started(
        &self,
        caller: &PrincipalRef,
        route: ConnectionLease,
        incarnation: GrantIncarnation,
        status: v1::TransferStatus,
        maximum_bytes: u64,
    ) -> Result<DownloadedFile, FileError> {
        let size = status.declared_size;
        if size > maximum_bytes || size > 1_048_576 {
            return Err(FileError::ResourceExhausted);
        }
        let mut digest = [0; 32];
        digest.copy_from_slice(&status.sha256);
        let transfer = status.transfer_uuid.ok_or(FileError::Unavailable)?;
        let id = uuid::Uuid::from_slice(&transfer.value).map_err(|_| FileError::Unavailable)?;
        self.require_incarnation(caller, route, incarnation).await?;
        let (demand, receiver) = self
            .data
            .request_file(route, id, Instant::now())
            .map_err(|_| FileError::DeviceUnavailable)?;
        self.control
            .notify(route, v1::envelope::Payload::DataChannelDemand(demand))
            .await
            .map_err(control_error)?;
        // Caller revocation must stop a long-running stream even when the
        // enrolled device remains connected and other callers are authorized.
        let delivery = receive_file(
            receiver,
            &transfer,
            size,
            self.data.policy().file_progress_timeout,
        );
        tokio::pin!(delivery);
        let mut grant_check = tokio::time::interval(Duration::from_secs(3));
        let payload = loop {
            tokio::select! {
                result = &mut delivery => break result?,
                _ = grant_check.tick() => {
                    self.require_incarnation(caller, route, incarnation).await?;
                }
            }
        };
        if <[u8; 32]>::from(Sha256::digest(&payload)) != digest {
            return Err(FileError::IntegrityMismatch);
        }
        self.require_incarnation(caller, route, incarnation).await?;
        Ok(DownloadedFile {
            data: payload,
            sha256: digest,
        })
    }

    async fn begin(
        &self,
        route: ConnectionLease,
        path: &str,
    ) -> Result<v1::TransferStatus, FileError> {
        let result = self
            .control
            .issue(
                route,
                v1::command::Action::BeginDownload(Box::new(v1::BeginDownload {
                    path: path.to_owned(),
                })),
            )
            .await
            .map_err(control_error)?;
        let v1::command_result::Result::Transfer(status) = final_file_result(result)? else {
            return Err(FileError::Unavailable);
        };
        if status.state != i32::from(v1::TransferState::Active)
            || status.direction != i32::from(v1::TransferDirection::Download)
            || status.acknowledged_offset != 0
            || status.sha256.len() != 32
            || status
                .transfer_uuid
                .as_ref()
                .is_none_or(|uuid| uuid::Uuid::from_slice(&uuid.value).is_err())
        {
            return Err(FileError::Unavailable);
        }
        Ok(status)
    }
}

impl DataDownloadGateway {
    async fn upload_owned(
        &self,
        caller: &PrincipalRef,
        route: ConnectionLease,
        path: &str,
        bytes: Vec<u8>,
        overwrite: bool,
    ) -> Result<UploadedFile, FileError> {
        let incarnation = self
            .access
            .active_incarnation(caller, route.device_uuid)
            .await
            .map_err(|_| FileError::Unavailable)?
            .ok_or(FileError::NotFound)?;
        let size = bytes.len() as u64;
        let digest: [u8; 32] = Sha256::digest(&bytes).into();
        let result = self
            .control
            .issue(
                route,
                v1::command::Action::BeginUpload(Box::new(v1::BeginUpload {
                    path: path.to_owned(),
                    declared_size: size,
                    sha256: digest.to_vec(),
                    overwrite,
                })),
            )
            .await
            .map_err(control_error)?;
        let v1::command_result::Result::Transfer(status) = final_file_result(result)? else {
            return Err(FileError::Unavailable);
        };
        if status.direction != i32::from(v1::TransferDirection::Upload)
            || status.state != i32::from(v1::TransferState::Active)
            || status.declared_size != size
            || status.acknowledged_offset != 0
            || status.sha256.as_slice() != digest
        {
            return Err(FileError::Unavailable);
        }
        let transfer = status.transfer_uuid.ok_or(FileError::Unavailable)?;
        let id = uuid::Uuid::from_slice(&transfer.value).map_err(|_| FileError::Unavailable)?;
        if id.is_nil() {
            return Err(FileError::Unavailable);
        }
        let uploaded = self
            .upload_started(caller, route, incarnation, id, bytes)
            .await;
        if uploaded.is_err() {
            self.data.cancel_file(route, id);
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                self.control.issue(
                    route,
                    v1::command::Action::CancelTransfer(Box::new(v1::CancelTransfer {
                        transfer_uuid: Some(transfer),
                    })),
                ),
            )
            .await;
        }
        uploaded.map(|()| UploadedFile {
            size,
            sha256: digest,
        })
    }

    async fn upload_started(
        &self,
        caller: &PrincipalRef,
        route: ConnectionLease,
        incarnation: GrantIncarnation,
        transfer: uuid::Uuid,
        bytes: Vec<u8>,
    ) -> Result<(), FileError> {
        self.require_incarnation(caller, route, incarnation).await?;
        let (demand, result) = self
            .data
            .request_upload(route, transfer, bytes, Instant::now())
            .map_err(|_| FileError::DeviceUnavailable)?;
        self.control
            .notify(route, v1::envelope::Payload::DataChannelDemand(demand))
            .await
            .map_err(control_error)?;
        let mut permissions = tokio::time::interval(Duration::from_secs(3));
        tokio::pin!(result);
        let deadline = tokio::time::sleep(Duration::from_secs(45));
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                outcome = &mut result => {
                    outcome.map_err(|_| FileError::DeviceUnavailable)?
                        .map_err(|_| FileError::Unavailable)?;
                    break;
                }
                _ = permissions.tick() => {
                    self.require_incarnation(caller, route, incarnation).await?;
                }
                () = &mut deadline => return Err(FileError::Unavailable),
            }
        }
        self.require_incarnation(caller, route, incarnation).await?;
        let response = self
            .control
            .issue(
                route,
                v1::command::Action::CompleteUpload(Box::new(v1::CompleteUpload {
                    transfer_uuid: Some(v1::Uuid {
                        value: transfer.as_bytes().to_vec(),
                    }),
                })),
            )
            .await
            .map_err(control_error)?;
        if !matches!(
            final_file_result(response)?,
            v1::command_result::Result::Acknowledged(_)
        ) {
            return Err(FileError::Unavailable);
        }
        // Publication may have completed before access was revoked.
        // Never invite a blind retry of a potentially committed upload.
        if self
            .require_incarnation(caller, route, incarnation)
            .await
            .is_err()
        {
            return Err(FileError::OutcomeIndeterminate);
        }
        Ok(())
    }
}

impl FileTransferPort for DataDownloadGateway {
    fn download<'a>(
        &'a self,
        caller: &'a PrincipalRef,
        route: ConnectionLease,
        path: &'a str,
        maximum_bytes: u64,
    ) -> FileFuture<'a, DownloadedFile> {
        Box::pin(async move {
            self.download_owned(caller, route, path, maximum_bytes)
                .await
        })
    }
    fn upload<'a>(
        &'a self,
        caller: &'a PrincipalRef,
        route: ConnectionLease,
        path: &'a str,
        bytes: Vec<u8>,
        overwrite: bool,
    ) -> FileFuture<'a, UploadedFile> {
        Box::pin(async move {
            self.upload_owned(caller, route, path, bytes, overwrite)
                .await
        })
    }
}

fn final_file_result(result: v1::CommandResult) -> Result<v1::command_result::Result, FileError> {
    use v1::{ErrorCode, OperationState, command_result::Result as Reply};
    if result.state == i32::from(OperationState::Indeterminate) {
        return Err(FileError::OutcomeIndeterminate);
    }
    if result.state != i32::from(OperationState::Completed) {
        return Err(match result.result {
            Some(Reply::Failure(failure)) => match ErrorCode::try_from(failure.code) {
                Ok(ErrorCode::InvalidArgument) => FileError::InvalidInput,
                Ok(ErrorCode::NotFound | ErrorCode::AccessDenied | ErrorCode::SessionNotFound) => {
                    FileError::NotFound
                }
                Ok(ErrorCode::DeviceUnavailable | ErrorCode::StaleConnection) => {
                    FileError::DeviceUnavailable
                }
                Ok(ErrorCode::CapabilityDisabled) => FileError::CapabilityDisabled,
                Ok(ErrorCode::ResourceExhausted) => FileError::ResourceExhausted,
                Ok(ErrorCode::OutcomeIndeterminate) => FileError::OutcomeIndeterminate,
                Ok(ErrorCode::TransferConflict) => FileError::TransferConflict,
                Ok(ErrorCode::IntegrityMismatch) => FileError::IntegrityMismatch,
                _ => FileError::Unavailable,
            },
            _ => FileError::Unavailable,
        });
    }
    result.result.ok_or(FileError::Unavailable)
}

fn control_error(error: GatewayIssueError) -> FileError {
    match error {
        GatewayIssueError::Unavailable => FileError::DeviceUnavailable,
        GatewayIssueError::ResourceExhausted => FileError::ResourceExhausted,
        GatewayIssueError::OutcomeIndeterminate => FileError::OutcomeIndeterminate,
    }
}

async fn receive_file(
    mut rx: mpsc::Receiver<v1::TransferChunk>,
    identity: &v1::Uuid,
    size: u64,
    progress_timeout: Duration,
) -> Result<Vec<u8>, FileError> {
    let capacity = usize::try_from(size).map_err(|_| FileError::ResourceExhausted)?;
    let mut bytes = Vec::with_capacity(capacity);
    loop {
        let part = tokio::time::timeout(progress_timeout, rx.recv())
            .await
            .map_err(|_| FileError::Unavailable)?
            .ok_or(FileError::Unavailable)?;
        if part.transfer_uuid.as_ref() != Some(identity)
            || part.offset != bytes.len() as u64
            || part.data.len() > MAX_CHUNK
            || (part.data.is_empty() && !part.eof)
            || part.data.len() > capacity.saturating_sub(bytes.len())
        {
            return Err(FileError::IntegrityMismatch);
        }
        bytes.extend_from_slice(&part.data);
        if part.eof {
            if bytes.len() != capacity {
                return Err(FileError::IntegrityMismatch);
            }
            return Ok(bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_command_failures_preserve_typed_codes_and_uncertain_outcomes() {
        use v1::{ErrorCode, OperationState, command_result::Result as Reply};
        let cases = [
            (ErrorCode::InvalidArgument, FileError::InvalidInput),
            (ErrorCode::NotFound, FileError::NotFound),
            (ErrorCode::AccessDenied, FileError::NotFound),
            (ErrorCode::SessionNotFound, FileError::NotFound),
            (ErrorCode::DeviceUnavailable, FileError::DeviceUnavailable),
            (ErrorCode::StaleConnection, FileError::DeviceUnavailable),
            (ErrorCode::CapabilityDisabled, FileError::CapabilityDisabled),
            (ErrorCode::ResourceExhausted, FileError::ResourceExhausted),
            (
                ErrorCode::OutcomeIndeterminate,
                FileError::OutcomeIndeterminate,
            ),
            (ErrorCode::TransferConflict, FileError::TransferConflict),
            (ErrorCode::IntegrityMismatch, FileError::IntegrityMismatch),
            (ErrorCode::Internal, FileError::Unavailable),
        ];
        for (code, expected) in cases {
            let result = v1::CommandResult {
                state: OperationState::Failed.into(),
                result: Some(Reply::Failure(v1::Failure {
                    code: code.into(),
                    ..Default::default()
                })),
                ..Default::default()
            };
            assert_eq!(final_file_result(result).err(), Some(expected));
        }
        let result = v1::CommandResult {
            state: OperationState::Indeterminate.into(),
            ..Default::default()
        };
        assert_eq!(
            final_file_result(result).err(),
            Some(FileError::OutcomeIndeterminate)
        );
    }

    #[tokio::test]
    async fn rejects_mismatched_offsets_before_exposing_any_bytes() {
        let (tx, rx) = mpsc::channel(2);
        let identity = v1::Uuid { value: vec![1; 16] };
        let response = receive_file(rx, &identity, 4, Duration::from_secs(10));
        let _ = tx.try_send(v1::TransferChunk {
            transfer_uuid: Some(identity.clone()),
            offset: 1,
            data: vec![1, 2, 3, 4],
            eof: true,
        });
        assert_eq!(response.await.err(), Some(FileError::IntegrityMismatch));
    }

    #[tokio::test]
    async fn assembles_bounded_binary_chunks_exactly() -> Result<(), Box<dyn std::error::Error>> {
        let (tx, rx) = mpsc::channel(2);
        let identity = v1::Uuid { value: vec![1; 16] };
        tx.send(v1::TransferChunk {
            transfer_uuid: Some(identity.clone()),
            offset: 0,
            data: vec![0, 255, 0],
            eof: false,
        })
        .await?;
        tx.send(v1::TransferChunk {
            transfer_uuid: Some(identity.clone()),
            offset: 3,
            data: vec![128, 4],
            eof: true,
        })
        .await?;
        assert_eq!(
            receive_file(rx, &identity, 5, Duration::from_secs(10))
                .await
                .map_err(|e| format!("{e:?}"))?,
            vec![0, 255, 0, 128, 4]
        );
        Ok(())
    }
}

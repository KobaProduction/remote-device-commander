//! Typed binary file-session commands over the authenticated control route.
//! The calling device runtime must first validate the complete live route.
//! File bytes themselves travel only over the subordinate data WSS.

use crate::{files::Files, wire, wire_terminal};
use rdc_protocol_wire::{DecodeLimits, validate_envelope};
use remote_device_commander_domain::{Error, TransferUuid};

fn transfer_uuid(value: Option<wire::Uuid>) -> Result<TransferUuid, Error> {
    let bytes: [u8; 16] = value
        .ok_or(Error::InvalidArgument)?
        .value
        .try_into()
        .map_err(|_| Error::InvalidArgument)?;
    TransferUuid::new(bytes)
}

fn status(
    transfer: TransferUuid,
    size: u64,
    digest: [u8; 32],
    direction: wire::TransferDirection,
    acknowledged: u64,
) -> wire::TransferStatus {
    wire::TransferStatus {
        transfer_uuid: Some(wire::Uuid {
            value: transfer.bytes().to_vec(),
        }),
        direction: direction.into(),
        state: wire::TransferState::Active.into(),
        declared_size: size,
        acknowledged_offset: acknowledged,
        sha256: digest.to_vec(),
        resumable: false,
    }
}

fn execute(
    files: &mut Files,
    action: wire::command::Action,
) -> Result<wire::command_result::Result, Error> {
    use wire::command::Action;
    use wire::command_result::Result as Output;
    match action {
        Action::BeginDownload(request) => {
            let (transfer, size, digest) = files.begin_download(&request.path)?;
            Ok(Output::Transfer(status(
                transfer,
                size,
                digest,
                wire::TransferDirection::Download,
                0,
            )))
        }
        Action::BeginUpload(request) => {
            let digest: [u8; 32] = request
                .sha256
                .as_slice()
                .try_into()
                .map_err(|_| Error::InvalidArgument)?;
            let transfer = files.begin_upload(
                &request.path,
                request.declared_size,
                digest,
                request.overwrite,
            )?;
            Ok(Output::Transfer(status(
                transfer,
                request.declared_size,
                digest,
                wire::TransferDirection::Upload,
                0,
            )))
        }
        Action::CompleteUpload(request) => {
            files.complete_upload(transfer_uuid(request.transfer_uuid)?)?;
            Ok(Output::Acknowledged(wire::Empty {}))
        }
        Action::GetTransfer(request) => {
            let transfer = transfer_uuid(request.transfer_uuid)?;
            let (size, digest, direction, acknowledged) =
                if let Ok((size, digest, acknowledged)) = files.upload_status(transfer) {
                    (size, digest, wire::TransferDirection::Upload, acknowledged)
                } else {
                    let (size, digest) = files.download_status(transfer)?;
                    (size, digest, wire::TransferDirection::Download, 0)
                };
            Ok(Output::Transfer(status(
                transfer,
                size,
                digest,
                direction,
                acknowledged,
            )))
        }
        Action::CancelTransfer(request) => {
            files.cancel(transfer_uuid(request.transfer_uuid)?)?;
            Ok(Output::Acknowledged(wire::Empty {}))
        }
        _ => Err(Error::CapabilityDisabled),
    }
}

/// Execute a file-session admission/cancellation command. File bytes never
/// enter the control command reply, only the verified transfer descriptor.
///
/// # Errors
/// Rejects missing command identity or malformed wire contents.
pub fn dispatch(files: &mut Files, envelope: wire::Envelope) -> Result<wire::Envelope, Error> {
    validate_envelope(&envelope, DecodeLimits::default()).map_err(|_| Error::InvalidArgument)?;
    let Some(wire::envelope::Payload::Command(command)) = envelope.payload else {
        return Err(Error::InvalidArgument);
    };
    let action = command.action.ok_or(Error::InvalidArgument)?;
    let (state, response) = match execute(files, action) {
        Ok(response) => (wire::OperationState::Completed, response),
        Err(error) => (
            if error == Error::OutcomeIndeterminate {
                wire::OperationState::Indeterminate
            } else {
                wire::OperationState::Failed
            },
            wire::command_result::Result::Failure(wire_terminal::failure(error)),
        ),
    };
    Ok(wire::Envelope {
        version: Some(wire::ProtocolVersion { major: 1, minor: 0 }),
        message_uuid: Some(wire_terminal::new_message_uuid()),
        fence: envelope.fence,
        operation_uuid: envelope.operation_uuid,
        trace_context: envelope.trace_context,
        payload: Some(wire::envelope::Payload::CommandResult(Box::new(
            wire::CommandResult {
                handler_duration_us: None,
                state: state.into(),
                result: Some(response),
            },
        ))),
    })
}

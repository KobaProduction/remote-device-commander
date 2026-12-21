//! Translate one private command into the same fenced application use cases.
use crate::{route_from_wire, terminal::PortableTerminals, wire};
use remote_device_commander_application::terminal::{TerminalSnapshot, TerminalState};
use remote_device_commander_application::{Device, LoopbackPort, StartTerminal};
use remote_device_commander_domain::{
    BootUuid, DeviceUuid, Error, LoopbackTarget, OperationUuid, TerminalSessionUuid,
};
use std::path::Path;

/// This build has not enabled an HTTP adapter; it cannot pretend a connection succeeded.
pub struct NoLoopback;
impl LoopbackPort for NoLoopback {
    fn open(&mut self, _: LoopbackTarget) -> Result<(), Error> {
        Err(Error::CapabilityDisabled)
    }
}
/// Application composition with real native terminals.
pub type OwnedDevice = Device<PortableTerminals, NoLoopback>;

/// Parse a configured stable device UUID through the maintained UUID parser.
/// # Errors
/// Rejects malformed or nil identity.
pub fn parse_device_uuid(value: &str) -> Result<DeviceUuid, Error> {
    DeviceUuid::new(
        *uuid::Uuid::parse_str(value)
            .map_err(|_| Error::InvalidArgument)?
            .as_bytes(),
    )
}
/// Generate one process-incarnation UUID; callers retain it across reconnects.
/// # Errors
/// Rejects an invalid generated identity.
pub fn new_boot_uuid() -> Result<BootUuid, Error> {
    BootUuid::new(*uuid::Uuid::new_v4().as_bytes())
}
/// Generate a fresh outer message identity for this transport boundary.
#[must_use]
pub fn new_message_uuid() -> wire::Uuid {
    wire::Uuid {
        value: uuid::Uuid::new_v4().as_bytes().to_vec(),
    }
}

fn terminal_uuid(value: Option<wire::Uuid>) -> Result<TerminalSessionUuid, Error> {
    TerminalSessionUuid::new(super::bytes(value)?)
}

fn snapshot(value: &TerminalSnapshot) -> wire::TerminalSession {
    wire::TerminalSession {
        terminal_session_uuid: Some(wire::Uuid {
            value: value.terminal_session_uuid.bytes().to_vec(),
        }),
        os_pid: u64::from(value.os_pid),
        state: match value.state {
            TerminalState::Running => wire::TerminalState::Running,
            TerminalState::Exited => wire::TerminalState::Exited,
            TerminalState::Terminated => wire::TerminalState::Terminated,
        }
        .into(),
        retained_base: value.retained_base,
        output_end: value.output_end,
        exit_code: value.exit_code,
        input_sequence: Some(value.input_sequence),
        output_complete: Some(value.output_complete),
    }
}

/// Map stable failures without leaking command strings, paths or credentials.
#[must_use]
pub fn failure(error: Error) -> wire::Failure {
    let code = match error {
        Error::Unauthenticated => wire::ErrorCode::Unauthenticated,
        Error::DeviceUnavailable => wire::ErrorCode::DeviceUnavailable,
        Error::DeadlineExceeded => wire::ErrorCode::DeadlineExceeded,
        Error::InvalidArgument => wire::ErrorCode::InvalidArgument,
        Error::StaleConnection => wire::ErrorCode::StaleConnection,
        Error::CapabilityDisabled => wire::ErrorCode::CapabilityDisabled,
        Error::OperationConflict => wire::ErrorCode::OperationConflict,
        Error::SessionNotFound => wire::ErrorCode::SessionNotFound,
        Error::ResourceExhausted => wire::ErrorCode::ResourceExhausted,
        Error::OutcomeIndeterminate => wire::ErrorCode::OutcomeIndeterminate,
        Error::IntegrityMismatch => wire::ErrorCode::IntegrityMismatch,
        Error::TransferConflict => wire::ErrorCode::TransferConflict,
        Error::CursorGap | Error::Io | Error::Internal => wire::ErrorCode::Internal,
    };
    wire::Failure {
        code: code.into(),
        retry: wire::RetryDisposition::Never.into(),
        message: "Device operation did not complete".into(),
        detail: None,
    }
}

fn execute(
    device: &mut OwnedDevice,
    envelope: &wire::Envelope,
    command: wire::Command,
    working_directory: &Path,
) -> Result<wire::command_result::Result, Error> {
    use wire::command::Action;
    use wire::command_result::Result as Output;
    let route = route_from_wire(envelope.fence.clone().ok_or(Error::InvalidArgument)?)?;
    let operation = OperationUuid::new(super::bytes(envelope.operation_uuid.clone())?)?;
    match command.action.ok_or(Error::InvalidArgument)? {
        Action::StartTerminal(request) => {
            let sequence = request.launch_sequence;
            let request = StartTerminal {
                command: request.command,
                shell: if request.shell.is_empty() {
                    if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.into()
                } else {
                    request.shell
                },
                working_directory: if request.working_directory.is_empty() {
                    working_directory.to_string_lossy().into_owned()
                } else {
                    request.working_directory
                },
            };
            let session = device.start_terminal_once(route, operation, sequence, &request)?;
            Ok(Output::Terminal(snapshot(
                &device.terminal(route, session)?,
            )))
        }
        Action::ListTerminals(_) => Ok(Output::Terminals(wire::TerminalList {
            sessions: device.terminals(route)?.iter().map(snapshot).collect(),
        })),
        Action::ReadTerminal(request) => {
            let output = device.read_terminal(
                route,
                terminal_uuid(request.terminal_session_uuid)?,
                request.cursor,
                request.max_bytes as usize,
            )?;
            Ok(Output::TerminalOutput(wire::TerminalOutput {
                terminal_session_uuid: Some(wire::Uuid {
                    value: output.terminal_session_uuid.bytes().to_vec(),
                }),
                offset: output.offset,
                data: output.data,
                retained_base: output.retained_base,
                output_end: output.output_end,
                channel: wire::OutputChannel::Pty.into(),
            }))
        }
        Action::WriteTerminal(request) => {
            device.write_terminal(
                route,
                terminal_uuid(request.terminal_session_uuid)?,
                request.input_sequence,
                &request.input,
            )?;
            Ok(Output::Acknowledged(wire::Empty {}))
        }
        Action::ResizeTerminal(request) => {
            device.resize_terminal(
                route,
                terminal_uuid(request.terminal_session_uuid)?,
                u16::try_from(request.columns).map_err(|_| Error::InvalidArgument)?,
                u16::try_from(request.rows).map_err(|_| Error::InvalidArgument)?,
            )?;
            Ok(Output::Acknowledged(wire::Empty {}))
        }
        Action::TerminateTerminal(request) => {
            device.terminate_terminal(route, terminal_uuid(request.terminal_session_uuid)?)?;
            Ok(Output::Acknowledged(wire::Empty {}))
        }
        _ => Err(Error::CapabilityDisabled),
    }
}

fn cursor_gap_failure(
    device: &mut OwnedDevice,
    envelope: &wire::Envelope,
) -> Result<wire::Failure, Error> {
    let Some(wire::envelope::Payload::Command(command)) = &envelope.payload else {
        return Err(Error::InvalidArgument);
    };
    let Some(wire::command::Action::ReadTerminal(read)) = &command.action else {
        return Err(Error::InvalidArgument);
    };
    let route = route_from_wire(envelope.fence.clone().ok_or(Error::InvalidArgument)?)?;
    let session = terminal_uuid(read.terminal_session_uuid.clone())?;
    let snapshot = device.terminal(route, session)?;
    if read.cursor >= snapshot.retained_base || snapshot.retained_base > snapshot.output_end {
        return Err(Error::Internal);
    }
    Ok(wire::Failure {
        code: wire::ErrorCode::CursorGap.into(),
        retry: wire::RetryDisposition::SafeRead.into(),
        message: "Requested terminal output is no longer retained".into(),
        detail: Some(wire::failure::Detail::CursorGap(wire::CursorGap {
            requested: read.cursor,
            retained_base: snapshot.retained_base,
            end: snapshot.output_end,
        })),
    })
}

/// Dispatch a validated command at the typed boundary; every effect checks its full route.
/// # Errors
/// Rejects malformed outer payloads before any OS operation.
pub fn dispatch(
    device: &mut OwnedDevice,
    envelope: wire::Envelope,
    working_directory: &Path,
) -> Result<wire::Envelope, Error> {
    let Some(wire::envelope::Payload::Command(command)) = envelope.payload.clone() else {
        return Err(Error::InvalidArgument);
    };
    let outcome = execute(device, &envelope, *command, working_directory);
    let (state, result) = match outcome {
        Ok(output) => (wire::OperationState::Completed, output),
        Err(error) => {
            let error_detail = if error == Error::CursorGap {
                cursor_gap_failure(device, &envelope).unwrap_or_else(|_| failure(Error::Internal))
            } else {
                failure(error)
            };
            (
                if error == Error::OutcomeIndeterminate {
                    wire::OperationState::Indeterminate
                } else {
                    wire::OperationState::Failed
                },
                wire::command_result::Result::Failure(error_detail),
            )
        }
    };
    Ok(wire::Envelope {
        version: Some(wire::ProtocolVersion { major: 1, minor: 0 }),
        message_uuid: Some(new_message_uuid()),
        fence: envelope.fence,
        operation_uuid: envelope.operation_uuid,
        trace_context: envelope.trace_context,
        payload: Some(wire::envelope::Payload::CommandResult(Box::new(
            wire::CommandResult {
                handler_duration_us: None,
                state: state.into(),
                result: Some(result),
            },
        ))),
    })
}

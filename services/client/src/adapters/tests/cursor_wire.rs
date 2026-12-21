//! Real retained-output errors remain typed across the wire adapter.
use remote_device_commander_adapters::{
    terminal::PortableTerminals,
    wire,
    wire_terminal::{self, NoLoopback, OwnedDevice},
};
use remote_device_commander_application::{Device, StartTerminal};
use remote_device_commander_domain::{
    BootUuid, ConnectionUuid, DeviceUuid, Error, OperationUuid, ProxyPolicy, RouteFence,
    ServerEpochUuid, TerminalSessionUuid,
};
use std::time::{Duration, Instant};

fn read(route: RouteFence, session: TerminalSessionUuid, cursor: u64) -> wire::Envelope {
    let id = |bytes: [u8; 16]| {
        Some(wire::Uuid {
            value: bytes.to_vec(),
        })
    };
    wire::Envelope {
        version: Some(wire::ProtocolVersion { major: 1, minor: 0 }),
        message_uuid: Some(wire_terminal::new_message_uuid()),
        fence: Some(wire::RouteFence {
            device_uuid: id(route.device_uuid.bytes()),
            boot_uuid: id(route.boot_uuid.bytes()),
            connection_uuid: id(route.connection_uuid.bytes()),
            server_epoch_uuid: id(route.server_epoch_uuid.bytes()),
            generation: route.generation,
        }),
        operation_uuid: id([7; 16]),
        trace_context: None,
        payload: Some(wire::envelope::Payload::Command(Box::new(wire::Command {
            action: Some(wire::command::Action::ReadTerminal(Box::new(
                wire::ReadTerminal {
                    terminal_session_uuid: id(session.bytes()),
                    reader_uuid: id([9; 16]),
                    cursor,
                    max_bytes: 8,
                    wait_ms: 0,
                },
            ))),
        }))),
    }
}
fn failure(response: wire::Envelope) -> Result<wire::Failure, Error> {
    rdc_protocol_wire::validate_envelope(&response, rdc_protocol_wire::DecodeLimits::default())
        .map_err(|_| Error::InvalidArgument)?;
    match response.payload {
        Some(wire::envelope::Payload::CommandResult(result)) => match result.result {
            Some(wire::command_result::Result::Failure(failure)) => Ok(failure),
            _ => Err(Error::InvalidArgument),
        },
        _ => Err(Error::InvalidArgument),
    }
}

#[test]
fn evicted_cursor_has_required_gap_detail_and_future_cursor_is_invalid() -> Result<(), Error> {
    let directory = tempfile::tempdir().map_err(|_| Error::Io)?;
    let route = RouteFence {
        device_uuid: DeviceUuid::new([1; 16])?,
        boot_uuid: BootUuid::new([2; 16])?,
        connection_uuid: ConnectionUuid::new([3; 16])?,
        server_epoch_uuid: ServerEpochUuid::new([4; 16])?,
        generation: 1,
    };
    let mut device: OwnedDevice = Device::new(
        route,
        ProxyPolicy::default(),
        PortableTerminals::new(1, 8)?,
        NoLoopback,
    );
    let session = device.start_terminal_once(
        route,
        OperationUuid::new([6; 16])?,
        1,
        &StartTerminal {
            command: "echo RDC_GAP_OWNED_012345678901234567890".into(),
            shell: if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.into(),
            working_directory: directory.path().to_string_lossy().into_owned(),
        },
    )?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let completed = loop {
        let snapshot = device.terminal(route, session)?;
        if snapshot.output_complete && snapshot.retained_base > 0 {
            break snapshot;
        }
        if Instant::now() >= deadline {
            return Err(Error::DeadlineExceeded);
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let gap = failure(wire_terminal::dispatch(
        &mut device,
        read(route, session, 0),
        directory.path(),
    )?)?;
    assert_eq!(gap.code, i32::from(wire::ErrorCode::CursorGap));
    assert!(
        matches!(gap.detail,Some(wire::failure::Detail::CursorGap(detail)) if detail.requested==0 && detail.requested<detail.retained_base && detail.retained_base<=detail.end)
    );
    // Only a fully drained PTY has a stable exclusive output boundary.
    let future = completed.output_end + 1;
    let invalid = failure(wire_terminal::dispatch(
        &mut device,
        read(route, session, future),
        directory.path(),
    )?)?;
    assert_eq!(invalid.code, i32::from(wire::ErrorCode::InvalidArgument));
    assert!(invalid.detail.is_none());
    Ok(())
}

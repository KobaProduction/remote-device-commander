//! Behavioral contracts for hostile frames and transport-independent wire DTOs.

use prost::Message;
use rdc_protocol_wire::{DecodeLimits, WireViolation, decode_envelope, v1, validate_envelope};

fn uuid(seed: u8) -> v1::Uuid {
    v1::Uuid {
        value: vec![seed; 16],
    }
}

fn hello() -> v1::Envelope {
    v1::Envelope {
        version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
        message_uuid: Some(uuid(1)),
        payload: Some(v1::envelope::Payload::ClientHello(Box::new(
            v1::ClientHello {
                device_uuid: Some(uuid(2)),
                boot_uuid: Some(uuid(3)),
                client_version: "fixture".into(),
                release_channel: "nightly".into(),
                capabilities: Some(v1::Capabilities {
                    terminal: true,
                    files: true,
                    ..Default::default()
                }),
                limits: Some(v1::Limits {
                    max_envelope_bytes: 1024,
                    max_chunk_bytes: 256,
                    max_terminals: 1,
                    max_transfers: 1,
                    max_proxy_streams: 1,
                    retained_output_bytes: 1024,
                }),
            },
        ))),
        ..Default::default()
    }
}

fn routed(payload: v1::envelope::Payload) -> v1::Envelope {
    v1::Envelope {
        fence: Some(v1::RouteFence {
            device_uuid: Some(uuid(2)),
            boot_uuid: Some(uuid(3)),
            connection_uuid: Some(uuid(4)),
            server_epoch_uuid: Some(uuid(5)),
            generation: 1,
        }),
        operation_uuid: Some(uuid(6)),
        payload: Some(payload),
        ..hello()
    }
}

#[test]
fn hello_round_trips_without_route_authority_or_secrets() {
    let frame = hello();
    assert_eq!(
        decode_envelope(&frame.encode_to_vec(), DecodeLimits::default()),
        Ok(frame)
    );
}

#[test]
fn incompatible_or_missing_version_is_rejected() {
    let mut frame = hello();
    frame.version = Some(v1::ProtocolVersion { major: 2, minor: 0 });
    assert_eq!(
        validate_envelope(&frame, DecodeLimits::default()),
        Err(WireViolation::UnsupportedVersion)
    );
    frame.version = None;
    assert_eq!(
        validate_envelope(&frame, DecodeLimits::default()),
        Err(WireViolation::UnsupportedVersion)
    );
}

#[test]
fn missing_nil_and_malformed_message_identity_are_rejected() {
    for value in [
        None,
        Some(v1::Uuid { value: vec![0; 16] }),
        Some(v1::Uuid { value: vec![1; 15] }),
    ] {
        let frame = v1::Envelope {
            message_uuid: value,
            ..hello()
        };
        assert_eq!(
            validate_envelope(&frame, DecodeLimits::default()),
            Err(WireViolation::InvalidUuid)
        );
    }
}

#[test]
fn routed_messages_require_the_whole_nonzero_server_fence() {
    let payload = v1::envelope::Payload::Heartbeat(v1::Heartbeat {
        sequence: 1,
        processed_results: None,
    });
    let mut frame = routed(payload);
    frame.fence = None;
    assert_eq!(
        validate_envelope(&frame, DecodeLimits::default()),
        Err(WireViolation::InvalidFence)
    );
    frame.fence = Some(v1::RouteFence {
        generation: 0,
        ..Default::default()
    });
    assert_eq!(
        validate_envelope(&frame, DecodeLimits::default()),
        Err(WireViolation::InvalidFence)
    );
}

#[test]
fn hello_cannot_nominate_a_server_route_fence() {
    let frame = v1::Envelope {
        payload: hello().payload,
        ..routed(v1::envelope::Payload::Heartbeat(v1::Heartbeat::default()))
    };
    assert_eq!(
        validate_envelope(&frame, DecodeLimits::default()),
        Err(WireViolation::InvalidFence)
    );
}

#[test]
fn command_requires_operation_and_recognized_action() {
    let mut frame = routed(v1::envelope::Payload::Command(Box::default()));
    assert_eq!(
        validate_envelope(&frame, DecodeLimits::default()),
        Err(WireViolation::MissingPayload)
    );
    frame.operation_uuid = None;
    assert_eq!(
        validate_envelope(&frame, DecodeLimits::default()),
        Err(WireViolation::InvalidUuid)
    );
}

#[test]
fn terminal_reader_and_resource_are_explicit_separate_ids() {
    let command = v1::Command {
        action: Some(v1::command::Action::ReadTerminal(Box::new(
            v1::ReadTerminal {
                terminal_session_uuid: Some(uuid(7)),
                reader_uuid: None,
                cursor: 0,
                max_bytes: 64,
                wait_ms: 0,
            },
        ))),
    };
    let frame = routed(v1::envelope::Payload::Command(Box::new(command)));
    assert_eq!(
        validate_envelope(&frame, DecodeLimits::default()),
        Err(WireViolation::InvalidUuid)
    );
}

#[test]
fn oversized_or_overflowing_transfer_chunk_is_rejected() {
    let limits = DecodeLimits::new(1024, 16).unwrap_or_default();
    for (offset, bytes) in [(0, vec![1; 17]), (u64::MAX, vec![1; 1])] {
        let command = v1::Command {
            action: Some(v1::command::Action::WriteTransferChunk(Box::new(
                v1::WriteTransferChunk {
                    transfer_uuid: Some(uuid(8)),
                    offset,
                    data: bytes,
                },
            ))),
        };
        let frame = routed(v1::envelope::Payload::Command(Box::new(command)));
        assert_eq!(
            validate_envelope(&frame, limits),
            Err(WireViolation::InvalidChunk)
        );
    }
}

#[test]
fn frame_limit_is_checked_before_protobuf_decode() {
    let limits = DecodeLimits::new(32, 16).unwrap_or_default();
    assert_eq!(
        decode_envelope(&[0xff; 33], limits),
        Err(WireViolation::FrameTooLarge)
    );
}

#[test]
fn absent_or_unrecognized_payload_cannot_execute() {
    let frame = v1::Envelope {
        payload: None,
        ..hello()
    };
    assert_eq!(
        validate_envelope(&frame, DecodeLimits::default()),
        Err(WireViolation::MissingPayload)
    );
}

#[test]
fn additive_unknown_fields_do_not_break_known_messages() {
    let frame = hello();
    let mut bytes = frame.encode_to_vec();
    // Unknown field 100, wire type varint, value 1.
    bytes.extend_from_slice(&[0xa0, 0x06, 0x01]);
    assert_eq!(decode_envelope(&bytes, DecodeLimits::default()), Ok(frame));
}

#[test]
fn proxy_wire_target_is_literal_loopback_with_valid_port() {
    let command = v1::Command {
        action: Some(v1::command::Action::OpenProxy(Box::new(v1::OpenProxy {
            address: 99,
            port: 443,
            base_path: "/".into(),
        }))),
    };
    let frame = routed(v1::envelope::Payload::Command(Box::new(command)));
    assert_eq!(
        validate_envelope(&frame, DecodeLimits::default()),
        Err(WireViolation::InvalidValue)
    );
}

fn valid_output() -> v1::TerminalOutput {
    v1::TerminalOutput {
        terminal_session_uuid: Some(uuid(7)),
        offset: 0,
        data: b"ok".to_vec(),
        retained_base: 0,
        output_end: 2,
        channel: v1::OutputChannel::Pty.into(),
    }
}

fn result_frame(state: v1::OperationState, result: v1::command_result::Result) -> v1::Envelope {
    routed(v1::envelope::Payload::CommandResult(Box::new(
        v1::CommandResult {
            handler_duration_us: None,
            state: state.into(),
            result: Some(result),
        },
    )))
}

fn denied() -> v1::Failure {
    v1::Failure {
        code: v1::ErrorCode::AccessDenied.into(),
        retry: v1::RetryDisposition::Never.into(),
        message: "denied".into(),
        detail: None,
    }
}

#[test]
fn malformed_terminal_event_cannot_alias_nested_resource() {
    let output = v1::terminal_event::Event::Output(valid_output());
    let exited = v1::terminal_event::Event::Exited(v1::TerminalSession {
        terminal_session_uuid: Some(uuid(7)),
        os_pid: 123,
        state: v1::TerminalState::Exited.into(),
        retained_base: 0,
        output_end: 0,
        exit_code: Some(0),
        input_sequence: None,
        output_complete: None,
    });
    for event in [output, exited] {
        let frame = routed(v1::envelope::Payload::TerminalEvent(v1::TerminalEvent {
            terminal_session_uuid: Some(uuid(8)),
            event: Some(event),
        }));
        assert_eq!(
            validate_envelope(&frame, DecodeLimits::default()),
            Err(WireViolation::InvalidUuid)
        );
    }
}

#[test]
fn malformed_terminal_output_channel_is_rejected() {
    for channel in [0, 99] {
        let output = v1::TerminalOutput {
            channel,
            ..valid_output()
        };
        let frame = result_frame(
            v1::OperationState::Completed,
            v1::command_result::Result::TerminalOutput(output),
        );
        assert_eq!(
            validate_envelope(&frame, DecodeLimits::default()),
            Err(WireViolation::InvalidValue)
        );
    }
}

#[test]
fn malformed_supported_result_fields_are_rejected() {
    let file = v1::FileInfo {
        path: "fixture".into(),
        kind: 99,
        size: 1,
        line_count: None,
    };
    let results = [
        v1::command_result::Result::FileInfo(file.clone()),
        v1::command_result::Result::Directory(v1::DirectoryList {
            entries: vec![file],
            next_cursor: String::new(),
            truncated: false,
        }),
        v1::command_result::Result::Edit(v1::EditResult { replacements: 0 }),
        v1::command_result::Result::Search(v1::SearchStatus {
            search_uuid: Some(uuid(9)),
            state: 99,
            result_count: 0,
        }),
    ];
    for result in results {
        let frame = result_frame(v1::OperationState::Completed, result);
        assert_eq!(
            validate_envelope(&frame, DecodeLimits::default()),
            Err(WireViolation::InvalidValue)
        );
    }
}

#[test]
fn malformed_resume_failure_is_rejected() {
    let frame = routed(v1::envelope::Payload::ResumeResponse(v1::ResumeResponse {
        terminals: vec![],
        transfers: vec![],
        operations: vec![v1::OperationStatus {
            operation_uuid: Some(uuid(6)),
            state: v1::OperationState::Failed.into(),
            failure: Some(v1::Failure::default()),
        }],
    }));
    assert_eq!(
        validate_envelope(&frame, DecodeLimits::default()),
        Err(WireViolation::InvalidValue)
    );
}

#[test]
fn malformed_welcome_requires_capability_presence() {
    let frame = routed(v1::envelope::Payload::ServerWelcome(v1::ServerWelcome {
        capabilities: None,
        limits: Some(v1::Limits {
            max_envelope_bytes: 1024,
            max_chunk_bytes: 256,
            max_terminals: 1,
            max_transfers: 1,
            max_proxy_streams: 1,
            retained_output_bytes: 1024,
        }),
    }));
    assert_eq!(
        validate_envelope(&frame, DecodeLimits::default()),
        Err(WireViolation::InvalidValue)
    );
}

#[test]
fn malformed_operation_state_and_result_cannot_contradict() {
    let accepted = routed(v1::envelope::Payload::CommandAccepted(
        v1::CommandAccepted {
            state: v1::OperationState::Completed.into(),
        },
    ));
    let complete_failure = result_frame(
        v1::OperationState::Completed,
        v1::command_result::Result::Failure(denied()),
    );
    let failed_success = result_frame(
        v1::OperationState::Failed,
        v1::command_result::Result::Acknowledged(v1::Empty {}),
    );
    let wrong_indeterminate = result_frame(
        v1::OperationState::Indeterminate,
        v1::command_result::Result::Failure(denied()),
    );
    for frame in [
        accepted,
        complete_failure,
        failed_success,
        wrong_indeterminate,
    ] {
        assert_eq!(
            validate_envelope(&frame, DecodeLimits::default()),
            Err(WireViolation::InvalidValue)
        );
    }
}

#[test]
fn malformed_proxy_method_header_and_authority_path_are_rejected() {
    for (method, path, headers) in [
        ("GET\r\nHost: bad", "/", vec![]),
        ("GET", "/\\outside", vec![]),
        (
            "GET",
            "/",
            vec![v1::Header {
                name: "bad name".into(),
                value: "fixture".into(),
            }],
        ),
    ] {
        let command = v1::Command {
            action: Some(v1::command::Action::RequestProxy(Box::new(
                v1::RequestProxy {
                    proxy_session_uuid: Some(uuid(10)),
                    stream_uuid: Some(uuid(11)),
                    method: method.into(),
                    relative_path: path.into(),
                    headers,
                    body: vec![],
                    end_of_body: true,
                    stream_response: false,
                },
            ))),
        };
        let frame = routed(v1::envelope::Payload::Command(Box::new(command)));
        assert_eq!(
            validate_envelope(&frame, DecodeLimits::default()),
            Err(WireViolation::InvalidValue)
        );
    }
}

//! Private v1 message-product contracts; independent of live application state.

use rdc_protocol_wire::{DecodeLimits, WireViolation, v1, validate_envelope};

fn id(seed: u8) -> v1::Uuid {
    v1::Uuid {
        value: vec![seed; 16],
    }
}

fn frame(payload: v1::envelope::Payload) -> v1::Envelope {
    v1::Envelope {
        version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
        message_uuid: Some(id(1)),
        operation_uuid: Some(id(2)),
        fence: Some(v1::RouteFence {
            device_uuid: Some(id(3)),
            boot_uuid: Some(id(4)),
            connection_uuid: Some(id(5)),
            server_epoch_uuid: Some(id(6)),
            generation: 1,
        }),
        payload: Some(payload),
        trace_context: None,
    }
}

fn result(value: v1::command_result::Result) -> v1::Envelope {
    frame(v1::envelope::Payload::CommandResult(Box::new(
        v1::CommandResult {
            handler_duration_us: None,
            state: v1::OperationState::Completed.into(),
            result: Some(value),
        },
    )))
}

fn error(code: v1::ErrorCode) -> v1::Failure {
    v1::Failure {
        code: code.into(),
        retry: v1::RetryDisposition::Never.into(),
        message: "fixture".into(),
        detail: None,
    }
}

fn terminal(state: v1::TerminalState) -> v1::TerminalSession {
    v1::TerminalSession {
        terminal_session_uuid: Some(id(7)),
        os_pid: 123,
        state: state.into(),
        retained_base: 0,
        output_end: 0,
        exit_code: if state == v1::TerminalState::Exited {
            Some(0)
        } else {
            None
        },
        input_sequence: None,
        output_complete: None,
    }
}

fn transfer(state: v1::TransferState) -> v1::TransferStatus {
    v1::TransferStatus {
        transfer_uuid: Some(id(8)),
        direction: v1::TransferDirection::Upload.into(),
        state: state.into(),
        declared_size: 0,
        acknowledged_offset: 0,
        sha256: vec![
            0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f,
            0xb9, 0x24, 0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b,
            0x78, 0x52, 0xb8, 0x55,
        ],
        resumable: false,
    }
}

fn status(state: v1::SearchState, count: u64) -> v1::SearchStatus {
    v1::SearchStatus {
        search_uuid: Some(id(9)),
        state: state.into(),
        result_count: count,
    }
}

fn proxy() -> v1::ProxySession {
    v1::ProxySession {
        proxy_session_uuid: Some(id(10)),
        address: v1::LoopbackAddress::Ipv4.into(),
        port: 8080,
        base_path: "/".into(),
    }
}

#[test]
fn final_terminal_event_tag_requires_a_final_resource_state() {
    for (state, accepted) in [
        (v1::TerminalState::Running, false),
        (v1::TerminalState::Exited, true),
        (v1::TerminalState::Terminated, true),
    ] {
        let event = v1::TerminalEvent {
            terminal_session_uuid: Some(id(7)),
            event: Some(v1::terminal_event::Event::Exited(terminal(state))),
        };
        assert_eq!(
            validate_envelope(
                &frame(v1::envelope::Payload::TerminalEvent(event)),
                DecodeLimits::default()
            )
            .is_ok(),
            accepted,
            "{state:?}"
        );
    }
}

#[test]
fn transfer_event_state_failure_matrix_is_unambiguous() {
    use v1::{ErrorCode as E, TransferState as S};
    let columns = [
        None,
        Some(E::AccessDenied),
        Some(E::Cancelled),
        Some(E::DeadlineExceeded),
        Some(E::OutcomeIndeterminate),
    ];
    let rows = [
        (S::Active, [true, false, false, false, false]),
        (S::Completed, [true, false, false, false, false]),
        (S::Cancelled, [true, false, false, false, false]),
        (S::Failed, [false, true, false, true, false]),
        (S::Expired, [false, false, false, true, false]),
    ];
    for (state, expected) in rows {
        for (column, code) in columns.iter().enumerate() {
            let event = v1::TransferEvent {
                status: Some(transfer(state)),
                failure: code.map(error),
            };
            assert_eq!(
                validate_envelope(
                    &frame(v1::envelope::Payload::TransferEvent(event)),
                    DecodeLimits::default()
                )
                .is_ok(),
                expected[column],
                "{state:?} {code:?}"
            );
        }
    }
}

#[test]
fn current_resume_eligibility_is_active_only() {
    for state in [
        v1::TransferState::Active,
        v1::TransferState::Completed,
        v1::TransferState::Cancelled,
        v1::TransferState::Expired,
        v1::TransferState::Failed,
    ] {
        let value = v1::TransferStatus {
            resumable: true,
            ..transfer(state)
        };
        assert_eq!(
            validate_envelope(
                &result(v1::command_result::Result::Transfer(value)),
                DecodeLimits::default()
            )
            .is_ok(),
            state == v1::TransferState::Active,
            "{state:?}"
        );
    }
}

#[test]
fn operation_completion_does_not_require_resource_completion() {
    assert!(
        validate_envelope(
            &result(v1::command_result::Result::Terminal(terminal(
                v1::TerminalState::Running
            ))),
            DecodeLimits::default()
        )
        .is_ok()
    );
    for state in [
        v1::TransferState::Active,
        v1::TransferState::Failed,
        v1::TransferState::Expired,
    ] {
        assert!(
            validate_envelope(
                &result(v1::command_result::Result::Transfer(transfer(state))),
                DecodeLimits::default()
            )
            .is_ok()
        );
    }
    assert!(
        validate_envelope(
            &result(v1::command_result::Result::Search(status(
                v1::SearchState::Failed,
                0
            ))),
            DecodeLimits::default()
        )
        .is_ok()
    );
}

#[test]
fn every_present_optional_correlation_is_still_a_valid_uuid() {
    for operation_uuid in [
        Some(v1::Uuid { value: vec![0; 16] }),
        Some(v1::Uuid { value: vec![1; 15] }),
    ] {
        let value = v1::Envelope {
            operation_uuid,
            ..frame(v1::envelope::Payload::Heartbeat(v1::Heartbeat::default()))
        };
        assert_eq!(
            validate_envelope(&value, DecodeLimits::default()),
            Err(WireViolation::InvalidUuid)
        );
    }
    for operation_uuid in [None, Some(id(2))] {
        let value = v1::Envelope {
            operation_uuid,
            ..frame(v1::envelope::Payload::Heartbeat(v1::Heartbeat::default()))
        };
        assert!(validate_envelope(&value, DecodeLimits::default()).is_ok());
    }
}

#[test]
fn cursor_gap_detail_proves_lost_retained_output() {
    let cases = [
        (0, 5, 10, true),
        (5, 5, 10, false),
        (11, 5, 10, false),
        (0, 10, 5, false),
    ];
    for (requested, retained_base, end, accepted) in cases {
        let failure = v1::Failure {
            detail: Some(v1::failure::Detail::CursorGap(v1::CursorGap {
                requested,
                retained_base,
                end,
            })),
            ..error(v1::ErrorCode::CursorGap)
        };
        assert_eq!(
            validate_envelope(
                &frame(v1::envelope::Payload::Failure(failure)),
                DecodeLimits::default()
            )
            .is_ok(),
            accepted
        );
    }
    assert!(
        validate_envelope(
            &frame(v1::envelope::Payload::Failure(error(
                v1::ErrorCode::CursorGap
            ))),
            DecodeLimits::default()
        )
        .is_err()
    );
    let wrong_code = v1::Failure {
        detail: Some(v1::failure::Detail::CursorGap(v1::CursorGap {
            requested: 0,
            retained_base: 5,
            end: 10,
        })),
        ..error(v1::ErrorCode::AccessDenied)
    };
    assert!(
        validate_envelope(
            &frame(v1::envelope::Payload::Failure(wrong_code)),
            DecodeLimits::default()
        )
        .is_err()
    );
}

#[test]
fn limit_details_have_their_own_code_and_real_positive_budget() {
    for (code, resource, maximum, accepted) in [
        (v1::ErrorCode::ResourceExhausted, "streams", 4, true),
        (v1::ErrorCode::AccessDenied, "streams", 4, false),
        (v1::ErrorCode::ResourceExhausted, "", 4, false),
        (v1::ErrorCode::ResourceExhausted, "streams", 0, false),
    ] {
        let value = v1::Failure {
            detail: Some(v1::failure::Detail::LimitExceeded(v1::LimitExceeded {
                resource: resource.into(),
                maximum,
            })),
            ..error(code)
        };
        assert_eq!(
            validate_envelope(
                &frame(v1::envelope::Payload::Failure(value)),
                DecodeLimits::default()
            )
            .is_ok(),
            accepted
        );
    }
    assert!(
        validate_envelope(
            &frame(v1::envelope::Payload::Failure(error(
                v1::ErrorCode::ResourceExhausted
            ))),
            DecodeLimits::default()
        )
        .is_ok()
    );
}

#[test]
fn search_pages_are_self_consistent_and_allow_current_empty_polling() {
    let item = || v1::SearchMatch {
        path: "fixture.txt".into(),
        line_number: Some(1),
        text: "fixture".into(),
    };
    for (matches, next_offset, count, truncated, accepted) in [
        (vec![item()], 1, 2, true, true),
        (vec![], 2, 2, false, true),
        (vec![], 0, 0, false, true),
        (vec![item()], 0, 2, true, false),
        (vec![item()], 3, 2, false, false),
        (vec![item()], 1, 2, false, false),
        (vec![item()], 1, 1, true, false),
    ] {
        let value = v1::SearchResults {
            status: Some(status(v1::SearchState::Running, count)),
            matches,
            next_offset,
            truncated,
        };
        assert_eq!(
            validate_envelope(
                &result(v1::command_result::Result::SearchResults(value)),
                DecodeLimits::default()
            )
            .is_ok(),
            accepted
        );
    }
}

#[test]
fn nested_search_matches_require_real_paths_and_one_based_line_numbers() {
    for (path, line_number, accepted) in [
        ("fixture.txt", Some(1), true),
        ("fixture.txt", None, true),
        ("", Some(1), false),
        ("fixture.txt", Some(0), false),
    ] {
        let value = v1::SearchResults {
            status: Some(status(v1::SearchState::Completed, 1)),
            matches: vec![v1::SearchMatch {
                path: path.into(),
                line_number,
                text: String::new(),
            }],
            next_offset: 1,
            truncated: false,
        };
        assert_eq!(
            validate_envelope(
                &result(v1::command_result::Result::SearchResults(value)),
                DecodeLimits::default()
            )
            .is_ok(),
            accepted
        );
    }
}

#[test]
fn directory_continuation_and_truncation_are_a_single_contract() {
    for (cursor, truncated, accepted) in [
        ("", false, true),
        ("next", true, true),
        ("", true, false),
        ("next", false, false),
    ] {
        let value = v1::DirectoryList {
            entries: vec![],
            next_cursor: cursor.into(),
            truncated,
        };
        assert_eq!(
            validate_envelope(
                &result(v1::command_result::Result::Directory(value)),
                DecodeLimits::default()
            )
            .is_ok(),
            accepted
        );
    }
}

#[test]
fn each_typed_resume_request_collection_is_a_set() {
    for duplicate in [
        v1::ResumeRequest {
            terminal_session_uuids: vec![id(7), id(7)],
            ..Default::default()
        },
        v1::ResumeRequest {
            transfer_uuids: vec![id(8), id(8)],
            ..Default::default()
        },
        v1::ResumeRequest {
            accepted_operation_uuids: vec![id(9), id(9)],
            ..Default::default()
        },
    ] {
        assert!(
            validate_envelope(
                &frame(v1::envelope::Payload::ResumeRequest(duplicate)),
                DecodeLimits::default()
            )
            .is_err()
        );
    }
    let independent_namespaces = v1::ResumeRequest {
        terminal_session_uuids: vec![id(7)],
        transfer_uuids: vec![id(7)],
        accepted_operation_uuids: vec![id(7)],
    };
    assert!(
        validate_envelope(
            &frame(v1::envelope::Payload::ResumeRequest(independent_namespaces)),
            DecodeLimits::default()
        )
        .is_ok()
    );
}

#[test]
fn snapshot_lists_cannot_select_an_accidental_last_item_wins() {
    let terminal_result = v1::command_result::Result::Terminals(v1::TerminalList {
        sessions: vec![
            terminal(v1::TerminalState::Running),
            terminal(v1::TerminalState::Running),
        ],
    });
    let search_result = v1::command_result::Result::Searches(v1::SearchList {
        searches: vec![
            status(v1::SearchState::Running, 0),
            status(v1::SearchState::Completed, 0),
        ],
    });
    let proxy_result = v1::command_result::Result::Proxies(v1::ProxyList {
        sessions: vec![proxy(), proxy()],
    });
    for value in [terminal_result, search_result, proxy_result] {
        assert!(validate_envelope(&result(value), DecodeLimits::default()).is_err());
    }
    let operation = v1::OperationStatus {
        operation_uuid: Some(id(11)),
        state: v1::OperationState::Running.into(),
        failure: None,
    };
    for duplicate in [
        v1::ResumeResponse {
            terminals: vec![
                terminal(v1::TerminalState::Running),
                terminal(v1::TerminalState::Exited),
            ],
            ..Default::default()
        },
        v1::ResumeResponse {
            transfers: vec![
                transfer(v1::TransferState::Active),
                transfer(v1::TransferState::Active),
            ],
            ..Default::default()
        },
        v1::ResumeResponse {
            operations: vec![operation.clone(), operation],
            ..Default::default()
        },
    ] {
        assert!(
            validate_envelope(
                &frame(v1::envelope::Payload::ResumeResponse(duplicate)),
                DecodeLimits::default()
            )
            .is_err()
        );
    }
}

#[test]
fn final_process_metadata_does_not_hide_retained_output() {
    let session = v1::TerminalSession {
        exit_code: Some(137),
        ..terminal(v1::TerminalState::Terminated)
    };
    let exited = v1::TerminalEvent {
        terminal_session_uuid: Some(id(7)),
        event: Some(v1::terminal_event::Event::Exited(session)),
    };
    assert!(
        validate_envelope(
            &frame(v1::envelope::Payload::TerminalEvent(exited)),
            DecodeLimits::default()
        )
        .is_ok()
    );
    let output = v1::TerminalOutput {
        terminal_session_uuid: Some(id(7)),
        channel: v1::OutputChannel::Stdout.into(),
        offset: 0,
        data: b"final".to_vec(),
        retained_base: 0,
        output_end: 5,
    };
    let event = v1::TerminalEvent {
        terminal_session_uuid: Some(id(7)),
        event: Some(v1::terminal_event::Event::Output(output)),
    };
    assert!(
        validate_envelope(
            &frame(v1::envelope::Payload::TerminalEvent(event)),
            DecodeLimits::default()
        )
        .is_ok()
    );
}

#[test]
fn typed_failure_details_are_validated_through_nested_projections() {
    let bad = v1::Failure {
        detail: Some(v1::failure::Detail::CursorGap(v1::CursorGap {
            requested: 5,
            retained_base: 5,
            end: 10,
        })),
        ..error(v1::ErrorCode::CursorGap)
    };
    let values = [
        frame(v1::envelope::Payload::TransferEvent(v1::TransferEvent {
            status: Some(transfer(v1::TransferState::Failed)),
            failure: Some(bad.clone()),
        })),
        frame(v1::envelope::Payload::ProxyEvent(v1::ProxyEvent {
            proxy_session_uuid: Some(id(10)),
            stream_uuid: Some(id(11)),
            event: Some(v1::proxy_event::Event::Failure(bad.clone())),
        })),
        frame(v1::envelope::Payload::ResumeResponse(v1::ResumeResponse {
            operations: vec![v1::OperationStatus {
                operation_uuid: Some(id(11)),
                state: v1::OperationState::Failed.into(),
                failure: Some(bad.clone()),
            }],
            ..Default::default()
        })),
        frame(v1::envelope::Payload::CommandResult(Box::new(
            v1::CommandResult {
                handler_duration_us: None,
                state: v1::OperationState::Failed.into(),
                result: Some(v1::command_result::Result::Failure(bad)),
            },
        ))),
    ];
    for value in values {
        assert!(validate_envelope(&value, DecodeLimits::default()).is_err());
    }
}

#[test]
fn file_metadata_and_returned_line_positions_have_one_meaning() {
    for (kind, accepted) in [
        (v1::FileKind::File, true),
        (v1::FileKind::Directory, false),
        (v1::FileKind::Symlink, false),
    ] {
        let value = v1::FileInfo {
            path: "fixture".into(),
            kind: kind.into(),
            size: 0,
            line_count: Some(0),
        };
        assert_eq!(
            validate_envelope(
                &result(v1::command_result::Result::FileInfo(value)),
                DecodeLimits::default()
            )
            .is_ok(),
            accepted
        );
    }
    for (line_offset, total_lines, accepted) in [(0, 0, true), (-1, 2, false), (3, 2, false)] {
        let value = v1::FileContents {
            data: vec![],
            line_offset,
            total_lines,
            truncated: false,
        };
        assert_eq!(
            validate_envelope(
                &result(v1::command_result::Result::FileContents(value)),
                DecodeLimits::default()
            )
            .is_ok(),
            accepted
        );
    }
}

#[test]
fn named_utf8_writes_reject_arbitrary_binary_but_allow_empty_text() {
    for (utf8_content, accepted) in [
        (vec![], true),
        (b"fixture".to_vec(), true),
        (vec![0xff], false),
    ] {
        let value = v1::WriteFile {
            path: "fixture.txt".into(),
            utf8_content,
            mode: v1::WriteMode::Rewrite.into(),
        };
        let command = v1::Command {
            action: Some(v1::command::Action::WriteFile(Box::new(value))),
        };
        assert_eq!(
            validate_envelope(
                &frame(v1::envelope::Payload::Command(Box::new(command))),
                DecodeLimits::default()
            )
            .is_ok(),
            accepted
        );
    }
}

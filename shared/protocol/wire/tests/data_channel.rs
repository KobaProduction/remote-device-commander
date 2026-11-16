//! Rejected auxiliary WSS frames must not reach any transport/OS effects.
use prost::Message as _;
use rdc_protocol_wire::{
    DecodeLimits, WireViolation, decode_data_envelope, v1, validate_data_envelope,
    validate_envelope,
};

fn id(value: u8) -> v1::Uuid {
    v1::Uuid {
        value: vec![value; 16],
    }
}

fn fence() -> v1::RouteFence {
    v1::RouteFence {
        device_uuid: Some(id(1)),
        boot_uuid: Some(id(2)),
        connection_uuid: Some(id(3)),
        server_epoch_uuid: Some(id(4)),
        generation: 1,
    }
}

fn control(payload: v1::envelope::Payload) -> v1::Envelope {
    v1::Envelope {
        version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
        message_uuid: Some(id(5)),
        fence: Some(fence()),
        payload: Some(payload),
        ..v1::Envelope::default()
    }
}

fn data(payload: v1::data_envelope::Payload) -> v1::DataEnvelope {
    v1::DataEnvelope {
        version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
        data_channel_uuid: Some(id(6)),
        control_fence: Some(fence()),
        message_uuid: Some(id(7)),
        payload: Some(payload),
    }
}

fn valid_demand() -> v1::DataChannelDemand {
    v1::DataChannelDemand {
        data_channel_uuid: Some(id(6)),
        nonce: vec![8; 32],
        expires_unix_ms: 1_900_000_000_000,
        max_chunk_bytes: 65_536,
        max_streams: 4,
        transfer_uuids: Vec::new(),
        upload_uuids: Vec::new(),
        proxy_streams: Vec::new(),
        file_progress_timeout_ms: 10_000,
        proxy_idle_timeout_ms: 300_000,
        http_stream_timeout_ms: 300_000,
        close_grace_timeout_ms: 2_000,
    }
}

#[test]
fn demand_requires_a_full_nonce_positive_expiry_and_bounded_limits() {
    let valid = control(v1::envelope::Payload::DataChannelDemand(valid_demand()));
    assert_eq!(validate_envelope(&valid, DecodeLimits::default()), Ok(()));

    for malformed in [
        v1::DataChannelDemand {
            nonce: vec![1; 31],
            ..valid_demand()
        },
        v1::DataChannelDemand {
            nonce: vec![0; 32],
            ..valid_demand()
        },
        v1::DataChannelDemand {
            expires_unix_ms: 0,
            ..valid_demand()
        },
        v1::DataChannelDemand {
            max_chunk_bytes: 262_145,
            ..valid_demand()
        },
        v1::DataChannelDemand {
            max_streams: 0,
            ..valid_demand()
        },
        v1::DataChannelDemand {
            max_streams: 5,
            ..valid_demand()
        },
        v1::DataChannelDemand {
            transfer_uuids: vec![id(9)],
            upload_uuids: vec![id(9)],
            ..valid_demand()
        },
        v1::DataChannelDemand {
            upload_uuids: vec![id(9), id(10), id(11), id(12), id(13)],
            ..valid_demand()
        },
        v1::DataChannelDemand {
            proxy_streams: (1..=5)
                .map(|i| v1::ProxyStreamRef {
                    proxy_session_uuid: Some(id(8)),
                    stream_uuid: Some(id(i)),
                })
                .collect(),
            ..valid_demand()
        },
        v1::DataChannelDemand {
            data_channel_uuid: None,
            ..valid_demand()
        },
    ] {
        assert_eq!(
            validate_envelope(
                &control(v1::envelope::Payload::DataChannelDemand(malformed)),
                DecodeLimits::default(),
            ),
            Err(WireViolation::InvalidValue)
        );
    }
    for malformed in [
        v1::DataChannelDemand {
            proxy_streams: vec![v1::ProxyStreamRef {
                proxy_session_uuid: None,
                stream_uuid: Some(id(9)),
            }],
            ..valid_demand()
        },
        v1::DataChannelDemand {
            proxy_streams: vec![v1::ProxyStreamRef {
                proxy_session_uuid: Some(id(8)),
                stream_uuid: None,
            }],
            ..valid_demand()
        },
    ] {
        assert_eq!(
            validate_envelope(
                &control(v1::envelope::Payload::DataChannelDemand(malformed)),
                DecodeLimits::default(),
            ),
            Err(WireViolation::InvalidUuid)
        );
    }
    let duplicate_upload = v1::DataChannelDemand {
        upload_uuids: vec![id(9), id(9)],
        ..valid_demand()
    };
    assert_eq!(
        validate_envelope(
            &control(v1::envelope::Payload::DataChannelDemand(duplicate_upload)),
            DecodeLimits::default(),
        ),
        Err(WireViolation::InvalidUuid)
    );
}

#[test]
fn negotiated_idle_timeouts_must_be_positive_and_within_limits() {
    for invalid in [
        v1::DataChannelDemand {
            file_progress_timeout_ms: 0,
            ..valid_demand()
        },
        v1::DataChannelDemand {
            proxy_idle_timeout_ms: 0,
            ..valid_demand()
        },
        v1::DataChannelDemand {
            http_stream_timeout_ms: 3_600_001,
            ..valid_demand()
        },
        v1::DataChannelDemand {
            close_grace_timeout_ms: 0,
            ..valid_demand()
        },
    ] {
        assert_eq!(
            validate_envelope(
                &control(v1::envelope::Payload::DataChannelDemand(invalid)),
                DecodeLimits::default(),
            ),
            Err(WireViolation::InvalidValue)
        );
    }
}

#[test]
fn control_data_state_and_close_require_valid_channel_identity() {
    let good = control(v1::envelope::Payload::DataChannelState(
        v1::DataChannelState {
            data_channel_uuid: Some(id(6)),
            phase: v1::DataChannelPhase::Active.into(),
        },
    ));
    assert_eq!(validate_envelope(&good, DecodeLimits::default()), Ok(()));
    let bad_phase = control(v1::envelope::Payload::DataChannelState(
        v1::DataChannelState {
            data_channel_uuid: Some(id(6)),
            phase: v1::DataChannelPhase::Unspecified.into(),
        },
    ));
    assert_eq!(
        validate_envelope(&bad_phase, DecodeLimits::default()),
        Err(WireViolation::InvalidValue)
    );
    let close = control(v1::envelope::Payload::DataChannelClose(
        v1::DataChannelClose {
            data_channel_uuid: None,
        },
    ));
    assert_eq!(
        validate_envelope(&close, DecodeLimits::default()),
        Err(WireViolation::InvalidUuid)
    );
}

#[test]
fn auxiliary_hello_requires_bound_id_fence_and_unpredictable_nonce_shape() {
    let valid = data(v1::data_envelope::Payload::Hello(v1::DataChannelHello {
        nonce: vec![8; 32],
    }));
    assert_eq!(
        validate_data_envelope(&valid, DecodeLimits::default()),
        Ok(())
    );
    assert_eq!(
        decode_data_envelope(&valid.encode_to_vec(), DecodeLimits::default()),
        Ok(valid.clone())
    );
    let mut stale = valid.clone();
    stale.control_fence = None;
    assert_eq!(
        validate_data_envelope(&stale, DecodeLimits::default()),
        Err(WireViolation::InvalidFence)
    );
    let bad = data(v1::data_envelope::Payload::Hello(v1::DataChannelHello {
        nonce: vec![8; 3],
    }));
    assert_eq!(
        validate_data_envelope(&bad, DecodeLimits::default()),
        Err(WireViolation::InvalidValue)
    );
}

#[test]
fn auxiliary_stream_credit_requires_a_typed_owner_and_bounded_nonzero_bytes() {
    let missing_owner = data(v1::data_envelope::Payload::Credit(v1::DataStreamCredit {
        stream: Some(v1::DataStreamRef { owner: None }),
        bytes_available: 1024,
    }));
    assert_eq!(
        validate_data_envelope(&missing_owner, DecodeLimits::default()),
        Err(WireViolation::InvalidUuid)
    );

    let credit = |bytes_available| {
        data(v1::data_envelope::Payload::Credit(v1::DataStreamCredit {
            stream: Some(v1::DataStreamRef {
                owner: Some(v1::data_stream_ref::Owner::TransferUuid(id(9))),
            }),
            bytes_available,
        }))
    };
    assert_eq!(
        validate_data_envelope(&credit(4096), DecodeLimits::default()),
        Ok(())
    );
    for invalid in [0, 262_145] {
        assert_eq!(
            validate_data_envelope(&credit(invalid), DecodeLimits::default()),
            Err(WireViolation::InvalidValue)
        );
    }
}

#[test]
fn bad_data_chunks_cancel_reasons_and_peer_versions_fail_closed() {
    let oversized = data(v1::data_envelope::Payload::FileChunk(v1::TransferChunk {
        transfer_uuid: Some(id(10)),
        offset: 0,
        data: vec![0x42; 262_145],
        eof: false,
    }));
    assert_eq!(
        validate_data_envelope(&oversized, DecodeLimits::default()),
        Err(WireViolation::InvalidChunk)
    );
    let unknown_reason = data(v1::data_envelope::Payload::Cancel(v1::DataStreamCancel {
        stream: Some(v1::DataStreamRef {
            owner: Some(v1::data_stream_ref::Owner::TransferUuid(id(9))),
        }),
        reason: v1::ErrorCode::Internal.into(),
    }));
    assert_eq!(
        validate_data_envelope(&unknown_reason, DecodeLimits::default()),
        Err(WireViolation::InvalidValue)
    );
    let mut future = data(v1::data_envelope::Payload::Hello(v1::DataChannelHello {
        nonce: vec![8; 32],
    }));
    future.version = Some(v1::ProtocolVersion { major: 2, minor: 0 });
    assert_eq!(
        validate_data_envelope(&future, DecodeLimits::default()),
        Err(WireViolation::UnsupportedVersion)
    );
}

#[test]
fn auxiliary_decode_rejects_oversized_frames_before_protobuf_allocation() {
    assert_eq!(
        decode_data_envelope(&vec![0; 1_048_577], DecodeLimits::default()),
        Err(WireViolation::FrameTooLarge)
    );
}

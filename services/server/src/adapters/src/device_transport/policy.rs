//! Establishment adds authenticated identity binding to shared wire checks.
use super::{TransportError, TransportPolicy};
use rdc_protocol_wire::{DecodeLimits, v1, validate_envelope};
use rdc_server_application::routing::VerifiedDevice;

pub(super) struct Negotiated {
    pub capabilities: v1::Capabilities,
    pub limits: v1::Limits,
}

pub(super) fn establish(
    frame: &v1::Envelope,
    device: VerifiedDevice,
    policy: &TransportPolicy,
) -> Result<Negotiated, TransportError> {
    validate_envelope(frame, DecodeLimits::default()).map_err(|_| TransportError::InvalidFrame)?;
    let Some(v1::envelope::Payload::ClientHello(hello)) = &frame.payload else {
        return Err(TransportError::InvalidFrame);
    };
    if hello
        .device_uuid
        .as_ref()
        .is_none_or(|value| value.value != device.device_uuid.value().as_bytes())
    {
        return Err(TransportError::Unauthenticated);
    }
    let mut capabilities = hello.capabilities.ok_or(TransportError::InvalidFrame)?;
    capabilities.terminal &= policy.capabilities.terminal;
    capabilities.files &= policy.capabilities.files;
    capabilities.http_proxy &= policy.capabilities.http_proxy;
    capabilities.search &= policy.capabilities.search;
    capabilities.process_admin &= policy.capabilities.process_admin;
    capabilities.shutdown &= policy.capabilities.shutdown;
    let offered = hello.limits.as_ref().ok_or(TransportError::InvalidFrame)?;
    let mut limits = v1::Limits {
        max_envelope_bytes: offered
            .max_envelope_bytes
            .min(policy.limits.max_envelope_bytes)
            .min(1_048_576),
        max_chunk_bytes: offered
            .max_chunk_bytes
            .min(policy.limits.max_chunk_bytes)
            .min(262_144),
        max_terminals: offered.max_terminals.min(policy.limits.max_terminals),
        max_transfers: offered.max_transfers.min(policy.limits.max_transfers),
        max_proxy_streams: offered
            .max_proxy_streams
            .min(policy.limits.max_proxy_streams),
        retained_output_bytes: offered
            .retained_output_bytes
            .min(policy.limits.retained_output_bytes),
    };
    limits.max_chunk_bytes = limits.max_chunk_bytes.min(limits.max_envelope_bytes);
    DecodeLimits::new(
        limits.max_envelope_bytes as usize,
        limits.max_chunk_bytes as usize,
    )
    .map_err(|_| TransportError::InvalidFrame)?;
    let enabled_counts = [
        (capabilities.terminal, limits.max_terminals),
        (capabilities.files, limits.max_transfers),
        (capabilities.http_proxy, limits.max_proxy_streams),
    ];
    if enabled_counts
        .into_iter()
        .any(|(enabled, count)| enabled && count == 0)
        || (capabilities.terminal && limits.retained_output_bytes == 0)
    {
        return Err(TransportError::InvalidFrame);
    }
    Ok(Negotiated {
        capabilities,
        limits,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use rdc_server_domain::{DeviceUuid, KeyFingerprint};
    use uuid::Uuid;

    fn wire(value: Uuid) -> v1::Uuid {
        v1::Uuid {
            value: value.as_bytes().to_vec(),
        }
    }
    fn fixture() -> (v1::Envelope, VerifiedDevice) {
        let device = DeviceUuid::new(Uuid::new_v4()).unwrap();
        let frame = v1::Envelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            message_uuid: Some(wire(Uuid::new_v4())),
            payload: Some(v1::envelope::Payload::ClientHello(Box::new(
                v1::ClientHello {
                    device_uuid: Some(wire(device.value())),
                    boot_uuid: Some(wire(Uuid::new_v4())),
                    client_version: "0.1.0".into(),
                    release_channel: "stable".into(),
                    capabilities: Some(v1::Capabilities::default()),
                    limits: Some(TransportPolicy::default().limits),
                },
            ))),
            ..Default::default()
        };
        (
            frame,
            VerifiedDevice {
                device_uuid: device,
                key: KeyFingerprint::new([7; 32]),
                expires_unix_ms: u64::MAX,
            },
        )
    }

    #[test]
    fn valid_hello_preserves_a_lower_offer() {
        let (frame, device) = fixture();
        assert!(establish(&frame, device, &TransportPolicy::default()).is_ok());
    }

    #[test]
    fn claimed_uuid_must_match_tls_identity() {
        let (frame, mut device) = fixture();
        device.device_uuid = DeviceUuid::new(Uuid::new_v4()).unwrap();
        assert!(establish(&frame, device, &TransportPolicy::default()).is_err());
    }

    #[test]
    fn client_cannot_enable_a_server_disabled_capability() {
        let (mut frame, device) = fixture();
        if let Some(v1::envelope::Payload::ClientHello(hello)) = &mut frame.payload {
            hello.capabilities.as_mut().unwrap().terminal = true;
        }
        let mut policy = TransportPolicy::default();
        policy.capabilities.terminal = false;
        let result = establish(&frame, device, &policy).unwrap();
        assert!(!result.capabilities.terminal);
    }

    #[test]
    fn disabled_capabilities_allow_zero_resource_budgets() {
        let (mut frame, device) = fixture();
        if let Some(v1::envelope::Payload::ClientHello(hello)) = &mut frame.payload {
            let limits = hello.limits.as_mut().unwrap();
            limits.max_transfers = 0;
            limits.max_proxy_streams = 0;
        }
        let negotiated = establish(&frame, device, &TransportPolicy::default()).unwrap();
        assert_eq!(negotiated.limits.max_transfers, 0);
        assert_eq!(negotiated.limits.max_proxy_streams, 0);
    }

    #[test]
    fn device_capacity_can_negotiate_one_or_ten_slots() {
        let (mut frame, device) = fixture();
        if let Some(v1::envelope::Payload::ClientHello(hello)) = &mut frame.payload {
            hello.limits.as_mut().unwrap().max_terminals = 10;
        }
        let mut policy = TransportPolicy::default();
        policy.limits.max_terminals = 10;
        assert_eq!(
            establish(&frame, device, &policy)
                .unwrap()
                .limits
                .max_terminals,
            10
        );
        policy.limits.max_terminals = 1;
        assert_eq!(
            establish(&frame, device, &policy)
                .unwrap()
                .limits
                .max_terminals,
            1
        );
    }

    #[test]
    fn limits_are_downward_negotiated() {
        let (frame, device) = fixture();
        let mut policy = TransportPolicy::default();
        policy.limits.max_envelope_bytes = 1024;
        policy.limits.max_chunk_bytes = 512;
        let result = establish(&frame, device, &policy).unwrap();
        assert_eq!(result.limits.max_envelope_bytes, 1024);
        assert_eq!(result.limits.max_chunk_bytes, 512);
    }
}

//! Endpoint and identity validation occurs before any device network effects.
use remote_device_commander_adapters::transport::{
    TlsCredentials, TransportKind, validate_endpoint,
};
use remote_device_commander_domain::Error;
#[test]
fn plaintext_or_ambiguous_device_endpoints_fail_closed() {
    for (kind, address) in [
        (TransportKind::Grpc, "http://127.0.0.1:9031"),
        (TransportKind::Wss, "ws://127.0.0.1:9032/device/v1/connect"),
        (TransportKind::Wss, "wss://host/arbitrary"),
        (
            TransportKind::Wss,
            "wss://user:secret@host/device/v1/connect",
        ),
        (TransportKind::Grpc, "https://host/?token=secret"),
    ] {
        assert_eq!(
            validate_endpoint(kind, address),
            Err(Error::InvalidArgument)
        );
    }
}
#[test]
fn malformed_missing_and_oversized_identity_material_is_rejected() {
    for material in [
        Vec::new(),
        b"not a certificate or private key".to_vec(),
        vec![0; 65537],
    ] {
        assert!(matches!(
            TlsCredentials::from_pem(&material, &material, &material),
            Err(Error::Unauthenticated)
        ));
    }
}
#[test]
fn fixed_secure_service_addresses_are_accepted() -> Result<(), Error> {
    validate_endpoint(TransportKind::Grpc, "https://localhost:9031")?;
    validate_endpoint(TransportKind::Wss, "wss://localhost:9032/device/v1/connect")?;
    Ok(())
}

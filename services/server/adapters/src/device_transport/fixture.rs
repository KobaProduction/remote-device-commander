//! Owned local TLS fixtures for runtime interoperability, never user credentials.
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, SanType,
};
use std::path::PathBuf;
use time::{Duration, OffsetDateTime};

#[test]
#[allow(clippy::unwrap_used, clippy::expect_used)]
fn owned_fixture_accepts_its_server_key_and_rejects_a_different_key() {
    let device_uuid = uuid::Uuid::new_v4();
    let now = OffsetDateTime::now_utc();
    let ca_key = KeyPair::generate().unwrap();
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.not_before = now - Duration::minutes(1);
    ca_params.not_after = now + Duration::days(90);
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let mut name = DistinguishedName::new();
    name.push(DnType::CommonName, "RDC owned local development CA");
    ca_params.distinguished_name = name;
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let issuer = Issuer::from_params(&ca_params, &ca_key);

    let server_key = KeyPair::generate().unwrap();
    let mut server_params =
        CertificateParams::new(vec!["localhost".into(), "127.0.0.1".into(), "::1".into()]).unwrap();
    server_params.not_before = now - Duration::minutes(1);
    server_params.not_after = now + Duration::days(7);
    server_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let server = server_params.signed_by(&server_key, &issuer).unwrap();

    let device_key = KeyPair::generate().unwrap();
    let mut device_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    device_params.subject_alt_names = vec![SanType::URI(
        format!("urn:rdc:device:{device_uuid}").try_into().unwrap(),
    )];
    device_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    let device_csr = device_params.serialize_request(&device_key).unwrap();

    let ca_pem = ca.pem();
    let server_pem = server.pem();
    let server_key_pem = server_key.serialize_pem();
    assert!(
        super::tls_config_from_pem(
            ca_pem.as_bytes(),
            server_pem.as_bytes(),
            server_key_pem.as_bytes(),
            b"h2"
        )
        .is_ok()
    );
    assert!(
        super::tls_config_from_pem(
            ca_pem.as_bytes(),
            server_pem.as_bytes(),
            device_key.serialize_pem().as_bytes(),
            b"h2"
        )
        .is_err()
    );

    let temporary = tempfile::tempdir().unwrap();
    let destination = std::env::var_os("RDC_TRANSPORT_FIXTURE_DIR")
        .map(PathBuf::from)
        .map_or_else(
            || temporary.path().join("owned-fixture"),
            |root| root.join(device_uuid.to_string()),
        );
    std::fs::create_dir_all(&destination).unwrap();
    for (name, value) in [
        ("ca.pem", ca_pem),
        ("ca.key", ca_key.serialize_pem()),
        ("server.pem", server_pem),
        ("server.key", server_key_pem),
        ("device.key", device_key.serialize_pem()),
        ("device.csr", device_csr.pem().unwrap()),
    ] {
        std::fs::write(destination.join(name), value).unwrap();
    }
    let manifest = serde_json::json!({
        "scope": "Synthetic owned local TLS fixture. Device CSR is NOT yet approved or issued.",
        "device_uuid": device_uuid.to_string(),
        "directory": destination,
        "ca_certificate": "ca.pem",
        "ca_private_key": "ca.key",
        "server_certificate": "server.pem",
        "server_private_key": "server.key",
        "device_private_key": "device.key",
        "device_csr": "device.csr"
    });
    std::fs::write(
        destination.join("fixture.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    println!("RDC_OWNED_TLS_FIXTURE={}", destination.display());
}

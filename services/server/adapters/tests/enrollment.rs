//! Actual CSR signature/key checks and server-constructed client certificate profile.
use rcgen::{
    BasicConstraints, CertificateParams, ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose,
};
use rdc_server_adapters::enrollment::{inspect_csr, issue_device_certificate};
use rdc_server_domain::DeviceUuid;
use rustls::pki_types::{CertificateDer, pem::PemObject};
#[test]
fn approved_csr_cannot_choose_another_san_or_ca_server_auth_profile()
-> Result<(), Box<dyn std::error::Error>> {
    let ca_key = KeyPair::generate()?;
    let mut ca_params = CertificateParams::default();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    let ca = ca_params.self_signed(&ca_key)?;
    let key = KeyPair::generate()?;
    let mut malicious = CertificateParams::new(vec!["attacker.example".into()])?;
    malicious.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    malicious.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let csr = malicious.serialize_request(&key)?;
    let binding = inspect_csr(csr.der().as_ref())?;
    assert_ne!(binding.csr_sha256, [0; 32]);
    let mut tampered = csr.der().as_ref().to_vec();
    let last = tampered.last_mut().ok_or("empty CSR")?;
    *last ^= 1;
    assert!(inspect_csr(&tampered).is_err());
    let device = DeviceUuid::new("00000000-0000-0000-0000-000000000001".parse()?)?;
    let pem = issue_device_certificate(
        csr.der().as_ref(),
        device,
        &ca.pem(),
        &ca_key.serialize_pem(),
    )?;
    let der = CertificateDer::from_pem_slice(pem.as_bytes())?;
    let (_, certificate) = x509_parser::parse_x509_certificate(der.as_ref())?;
    assert!(!certificate.is_ca());
    let usages = certificate
        .extended_key_usage()?
        .ok_or("missing explicit clientAuth")?;
    assert!(usages.value.client_auth);
    assert!(!usages.value.server_auth);
    assert!(!usages.value.any);
    let names = certificate
        .subject_alternative_name()?
        .ok_or("missing UUID SAN")?;
    assert_eq!(names.value.general_names.len(), 1);
    match &names.value.general_names[0] {
        x509_parser::extensions::GeneralName::URI(uri) => {
            assert_eq!(*uri, format!("urn:rdc:device:{}", device.value()));
        }
        _ => return Err("non-URI device identity".into()),
    }
    assert!(
        certificate.validity().not_after.timestamp()
            - certificate.validity().not_before.timestamp()
            <= 604_800
    );
    Ok(())
}

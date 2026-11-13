//! Maintained CSR verification and operator-controlled device certificate issuance.
use rcgen::{CertificateSigningRequestParams, Issuer, KeyPair, PublicKeyData};
use rdc_server_domain::{DeviceUuid, KeyFingerprint};
use rustls::pki_types::{CertificateDer, CertificateSigningRequestDer, pem::PemObject};
use sha2::{Digest, Sha256};
use x509_parser::{certification_request::X509CertificationRequest, prelude::FromDer};

/// Public, verified enrollment binding; contains no private material.
pub struct VerifiedCsr {
    /// Hash of the exact signed DER request.
    pub csr_sha256: [u8; 32],
    /// Hash of the proved P-256 `SubjectPublicKeyInfo`.
    pub key: KeyFingerprint,
}
/// Bounded public-identity validation failure.
#[derive(Debug)]
pub struct EnrollmentError(&'static str);
impl std::fmt::Display for EnrollmentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for EnrollmentError {}
fn csr_der(input: &[u8]) -> Result<CertificateSigningRequestDer<'static>, EnrollmentError> {
    if input.len() > 16 * 1024 {
        return Err(EnrollmentError("CSR exceeds enrollment limit"));
    }
    if input.starts_with(b"-----BEGIN") {
        CertificateSigningRequestDer::from_pem_slice(input)
            .map_err(|_| EnrollmentError("invalid CSR encoding"))
    } else {
        Ok(CertificateSigningRequestDer::from(input.to_vec()))
    }
}
/// Verifies the CSR signature and exact P-256 SPKI through maintained libraries.
///
/// # Errors
/// Rejects malformed/oversized/invalid-signature or unsupported-key requests.
pub fn inspect_csr(input: &[u8]) -> Result<VerifiedCsr, EnrollmentError> {
    let der = csr_der(input)?;
    CertificateSigningRequestParams::from_der(&der)
        .map_err(|_| EnrollmentError("invalid signed CSR"))?;
    let (remaining, request) = X509CertificationRequest::from_der(der.as_ref())
        .map_err(|_| EnrollmentError("invalid CSR structure"))?;
    if !remaining.is_empty() {
        return Err(EnrollmentError("trailing CSR data"));
    }
    let spki = &request.certification_request_info.subject_pki;
    let curve = spki
        .algorithm
        .parameters
        .as_ref()
        .and_then(|value| value.as_oid().ok())
        .map(|oid| oid.to_id_string());
    if spki.algorithm.algorithm.to_id_string() != "1.2.840.10045.2.1"
        || curve.as_deref() != Some("1.2.840.10045.3.1.7")
    {
        return Err(EnrollmentError("only P-256 device keys are supported"));
    }
    Ok(VerifiedCsr {
        csr_sha256: Sha256::digest(der.as_ref()).into(),
        key: KeyFingerprint::new(Sha256::digest(spki.raw).into()),
    })
}
/// Issues the approved public key using operator-supplied CA material.
///
/// # Errors
/// Rejects invalid CSR, non-CA/mismatched issuer, expiry and certificate construction.
pub fn issue_device_certificate(
    input: &[u8],
    device_uuid: DeviceUuid,
    ca_pem: &str,
    ca_key_pem: &str,
) -> Result<String, EnrollmentError> {
    inspect_csr(input)?;
    let der = csr_der(input)?;
    let mut request = CertificateSigningRequestParams::from_der(&der)
        .map_err(|_| EnrollmentError("invalid signed CSR"))?;
    let ca_der = CertificateDer::from_pem_slice(ca_pem.as_bytes())
        .map_err(|_| EnrollmentError("invalid CA encoding"))?;
    let (_, certificate) = x509_parser::parse_x509_certificate(ca_der.as_ref())
        .map_err(|_| EnrollmentError("invalid CA certificate"))?;
    if !certificate
        .basic_constraints()
        .map_err(|_| EnrollmentError("invalid CA constraints"))?
        .is_some_and(|v| v.value.ca)
        || !certificate
            .key_usage()
            .map_err(|_| EnrollmentError("invalid CA key usage"))?
            .is_some_and(|v| v.value.key_cert_sign())
        || !certificate.validity().is_valid()
    {
        return Err(EnrollmentError(
            "issuer is not a currently valid signing CA",
        ));
    }
    let key =
        KeyPair::from_pem(ca_key_pem).map_err(|_| EnrollmentError("invalid CA signing key"))?;
    if key.subject_public_key_info() != certificate.public_key().raw {
        return Err(EnrollmentError("CA key does not match certificate"));
    }
    let now = time::OffsetDateTime::now_utc();
    let not_after = now + time::Duration::days(7);
    if certificate.validity().not_after.timestamp() < not_after.unix_timestamp() {
        return Err(EnrollmentError("CA expires before credential lifetime"));
    }
    let mut params = rcgen::CertificateParams::default();
    params.distinguished_name = rcgen::DistinguishedName::new();
    params.subject_alt_names = vec![rcgen::SanType::URI(
        format!("urn:rdc:device:{}", device_uuid.value())
            .try_into()
            .map_err(|_| EnrollmentError("invalid device UUID SAN"))?,
    )];
    params.key_usages = vec![rcgen::KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ClientAuth];
    params.is_ca = rcgen::IsCa::NoCa;
    params.not_before = now;
    params.not_after = not_after;
    params.serial_number = Some(rcgen::SerialNumber::from_slice(
        uuid::Uuid::new_v4().as_bytes(),
    ));
    request.params = params;
    let issuer =
        Issuer::from_ca_cert_der(&ca_der, key).map_err(|_| EnrollmentError("invalid issuer"))?;
    request
        .signed_by(&issuer)
        .map(|certificate| certificate.pem())
        .map_err(|_| EnrollmentError("certificate issuance failed"))
}

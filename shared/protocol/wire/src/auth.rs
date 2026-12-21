//! Purpose-bound proof material for TLS-terminated control and data WSS.
//! These pure wire helpers do not authenticate a device; adapters verify
//! signatures and registry approval before establishing any route.

use crate::WireViolation;

/// Cryptographically random per-connection challenge length.
pub const CHALLENGE_BYTES: usize = 32;
/// SEC1 uncompressed point length for the approved P-256 device key.
pub const P256_POINT_BYTES: usize = 65;
/// Canonical DER P-256 `SubjectPublicKeyInfo` length.
pub const P256_SPKI_BYTES: usize = 91;

/// Different challenges are not interchangeable between sockets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthPurpose {
    /// Primary command and heartbeat channel.
    Control,
    /// Auxiliary file and device-local HTTP channel.
    Data,
    /// First-run pairing, never interchangeable with a live route proof.
    Pairing,
    /// Explicit permanent unregistration, distinct from an ordinary disconnect.
    Unregister,
}

/// Construct the signed, purpose-separated, versioned challenge bytes.
///
/// # Errors
/// Rejects invalid nonces and zero/incorrect device UUIDs.
pub fn proof_message(
    nonce: &[u8],
    device_uuid: &[u8],
    purpose: AuthPurpose,
) -> Result<Vec<u8>, WireViolation> {
    if nonce.len() != CHALLENGE_BYTES
        || nonce.iter().all(|byte| *byte == 0)
        || device_uuid.len() != 16
        || device_uuid.iter().all(|byte| *byte == 0)
    {
        return Err(WireViolation::InvalidValue);
    }
    let purpose_byte = match purpose {
        AuthPurpose::Control => 1,
        AuthPurpose::Data => 2,
        AuthPurpose::Pairing => 3,
        AuthPurpose::Unregister => 4,
    };
    let mut message = Vec::with_capacity(20 + 1 + CHALLENGE_BYTES + 16);
    message.extend_from_slice(b"RDC-DEVICE-AUTH-v1\0");
    message.push(purpose_byte);
    message.extend_from_slice(nonce);
    message.extend_from_slice(device_uuid);
    Ok(message)
}

/// Canonical P-256 SPKI wrapping an uncompressed SEC1 point.
///
/// # Errors
/// Rejects compressed, malformed, or non-P-256 points.
pub fn p256_spki(point: &[u8]) -> Result<[u8; P256_SPKI_BYTES], WireViolation> {
    const PREFIX: [u8; 26] = [
        0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08,
        0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
    ];
    if point.len() != P256_POINT_BYTES || point[0] != 0x04 {
        return Err(WireViolation::InvalidValue);
    }
    let mut result = [0u8; P256_SPKI_BYTES];
    result[..PREFIX.len()].copy_from_slice(&PREFIX);
    result[PREFIX.len()..].copy_from_slice(point);
    Ok(result)
}

/// Extract a P-256 point only from the exact supported SPKI encoding.
///
/// # Errors
/// Rejects alternate curves, noncanonical ASN.1, or compressed points.
pub fn p256_point(spki: &[u8]) -> Result<&[u8], WireViolation> {
    if spki.len() != P256_SPKI_BYTES {
        return Err(WireViolation::InvalidValue);
    }
    let point = &spki[P256_SPKI_BYTES - P256_POINT_BYTES..];
    if point[0] != 0x04 || p256_spki(point)?.as_slice() != spki {
        return Err(WireViolation::InvalidValue);
    }
    Ok(point)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonce_and_device_are_required_and_purposes_separated() -> Result<(), WireViolation> {
        let nonce = [4u8; CHALLENGE_BYTES];
        let uuid = [7u8; 16];
        let control = proof_message(&nonce, &uuid, AuthPurpose::Control)?;
        let data = proof_message(&nonce, &uuid, AuthPurpose::Data)?;
        assert_ne!(control, data);
        let unregister = proof_message(&nonce, &uuid, AuthPurpose::Unregister)?;
        assert_ne!(control, unregister);
        assert_ne!(data, unregister);
        assert_ne!(
            proof_message(&nonce, &uuid, AuthPurpose::Pairing)?,
            unregister
        );
        assert!(proof_message(&[0; CHALLENGE_BYTES], &uuid, AuthPurpose::Control).is_err());
        assert!(proof_message(&nonce, &[0; 16], AuthPurpose::Control).is_err());
        assert!(proof_message(&nonce[..31], &uuid, AuthPurpose::Control).is_err());
        Ok(())
    }

    #[test]
    fn spki_roundtrip_requires_canonical_p256_point() -> Result<(), WireViolation> {
        let mut point = [3u8; P256_POINT_BYTES];
        point[0] = 4;
        let spki = p256_spki(&point)?;
        assert_eq!(p256_point(&spki)?, point);
        let mut corrupted = spki;
        corrupted[15] = 0;
        assert!(p256_point(&corrupted).is_err());
        point[0] = 2;
        assert!(p256_spki(&point).is_err());
        Ok(())
    }
}

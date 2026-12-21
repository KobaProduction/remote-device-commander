//! Native device identity generation and platform-specific key protection.
use remote_device_commander_domain::Error;
use zeroize::Zeroizing;

/// Single versioned identity document and its bounded storage.
pub mod profile;

const WINDOWS_KEY_PREFIX: &[u8] = b"RDC-DPAPI-USER-v1\0";

/// A new locally generated identity. The private key is never printable.
pub struct GeneratedIdentity {
    /// Stable random UUID, independent of hardware identifiers.
    pub device_uuid: String,
    /// Signed public enrollment request for the existing approval contract.
    pub csr_pem: String,
    key: Zeroizing<Vec<u8>>,
}

impl GeneratedIdentity {
    /// Generate a UUID and a signed P-256 enrollment request using native Rust crypto.
    ///
    /// # Errors
    /// Returns an error if the system randomness source or signing operation fails.
    pub fn generate() -> Result<Self, Error> {
        let device_uuid = uuid::Uuid::new_v4().to_string();
        let pair = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)
            .map_err(|_| Error::Internal)?;
        let mut params = rcgen::CertificateParams::default();
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, device_uuid.clone());
        let csr_pem = params
            .serialize_request(&pair)
            .and_then(|csr| csr.pem())
            .map_err(|_| Error::Internal)?;
        let key = Zeroizing::new(pair.serialize_pem().into_bytes());
        Ok(Self {
            device_uuid,
            csr_pem,
            key,
        })
    }

    /// Encode the private key for local storage; Windows uses current-user DPAPI.
    /// On Unix the caller must create an owner-only file in an owner-only directory.
    ///
    /// # Errors
    /// Returns an error if OS protection fails. Never falls back to plaintext on Windows.
    pub fn storage_bytes(&self, server: &str) -> Result<Zeroizing<Vec<u8>>, Error> {
        protect_storage(&self.key, server, &self.device_uuid)
    }
}

// DPAPI is fallible; keep one result contract on all platforms.
#[cfg_attr(not(windows), allow(clippy::unnecessary_wraps))]
fn protect_storage(
    key: &[u8],
    server: &str,
    device_uuid: &str,
) -> Result<Zeroizing<Vec<u8>>, Error> {
    #[cfg(windows)]
    {
        let entropy = binding(server, device_uuid);
        let protected =
            windows_dpapi::encrypt_data(key, windows_dpapi::Scope::User, Some(entropy.as_bytes()))
                .map_err(|_| Error::Io)?;
        let mut result = WINDOWS_KEY_PREFIX.to_vec();
        result.extend_from_slice(&protected);
        Ok(Zeroizing::new(result))
    }
    #[cfg(not(windows))]
    {
        let _ = (server, device_uuid);
        Ok(Zeroizing::new(key.to_vec()))
    }
}

#[cfg(windows)]
fn binding(server: &str, device_uuid: &str) -> String {
    format!("RDC-DEVICE-KEY-v1\0{server}\0{device_uuid}")
}

/// Decode native or legacy PEM storage in memory, without exposing key material.
///
/// # Errors
/// Rejects foreign or undecryptable native credentials; preserves legacy PEM input.
pub(crate) fn decode_storage(
    stored: &[u8],
    server: &str,
    device_uuid: &str,
) -> Result<Zeroizing<Vec<u8>>, Error> {
    if let Some(protected) = stored.strip_prefix(WINDOWS_KEY_PREFIX) {
        #[cfg(windows)]
        {
            let entropy = binding(server, device_uuid);
            return windows_dpapi::decrypt_data(
                protected,
                windows_dpapi::Scope::User,
                Some(entropy.as_bytes()),
            )
            .map(Zeroizing::new)
            .map_err(|_| Error::Unauthenticated);
        }
        #[cfg(not(windows))]
        {
            let _ = (protected, server, device_uuid);
            return Err(Error::Unauthenticated);
        }
    }
    Ok(Zeroizing::new(stored.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_identity_is_random_and_roundtrips_protected_storage() -> Result<(), Error> {
        let first = GeneratedIdentity::generate()?;
        let second = GeneratedIdentity::generate()?;
        assert_ne!(first.device_uuid, second.device_uuid);
        assert!(
            first
                .csr_pem
                .starts_with("-----BEGIN CERTIFICATE REQUEST-----")
        );
        let server = "wss://fixture.invalid/device/v1/connect";
        let stored = first.storage_bytes(server)?;
        #[cfg(windows)]
        {
            assert!(stored.starts_with(WINDOWS_KEY_PREFIX));
            assert_ne!(stored.as_slice(), first.key.as_slice());
        }
        let decoded = decode_storage(&stored, server, &first.device_uuid)?;
        #[cfg(windows)]
        {
            assert!(
                decode_storage(
                    &stored,
                    "wss://other.invalid/device/v1/connect",
                    &first.device_uuid
                )
                .is_err()
            );
            assert!(decode_storage(&stored, server, &second.device_uuid).is_err());
        }
        assert_eq!(decoded.as_slice(), first.key.as_slice());
        #[cfg(feature = "wss")]
        super::super::transport::TlsCredentials::from_wss_pem(None, &decoded)?;
        Ok(())
    }
}

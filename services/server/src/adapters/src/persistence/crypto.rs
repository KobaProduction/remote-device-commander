//! Authenticated encryption of sensitive device metadata at rest.
//! Purpose-separated subkeys are derived; the root never leaves the server as a Bearer token.
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rdc_server_application::UseCaseError;
use ring::{
    aead, hkdf,
    rand::{SecureRandom as _, SystemRandom},
};

const VERSION: u8 = 1;
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;
const LABEL: &[u8] = b"rdc:v1:device-metadata-aead";

fn parse_root(value: &str) -> Result<[u8; 32], UseCaseError> {
    let chars = value.as_bytes();
    if chars.len() != 64 {
        return Err(UseCaseError::Unavailable);
    }
    let mut root = [0u8; 32];
    for (index, pair) in chars.chunks_exact(2).enumerate() {
        let hex = |byte: u8| match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        };
        let hi = hex(pair[0]).ok_or(UseCaseError::Unavailable)?;
        let lo = hex(pair[1]).ok_or(UseCaseError::Unavailable)?;
        root[index] = (hi << 4) | lo;
    }
    Ok(root)
}

/// Derive a distinct autonomous API credential without exposing the root
/// encryption key. This token is not OIDC and is not shared with Briareus.
///
/// # Errors
/// Rejects missing or malformed key material.
pub fn local_api_token(root_hex: &str) -> Result<String, UseCaseError> {
    let mut root = parse_root(root_hex)?;
    let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, b"rdc:encryption:v1");
    let derived = salt.extract(&root);
    root.fill(0);
    let binding = [b"rdc:v1:local-api-bearer".as_slice()];
    let subkey = derived
        .expand(&binding, hkdf::HKDF_SHA256)
        .map_err(|_| UseCaseError::Unavailable)?;
    let mut secret = [0u8; 32];
    subkey
        .fill(&mut secret)
        .map_err(|_| UseCaseError::Unavailable)?;
    let value = URL_SAFE_NO_PAD.encode(secret);
    secret.fill(0);
    Ok(value)
}

/// Opaque AES-256-GCM key derived for device metadata from the operator root.
pub struct FieldCipher {
    key: aead::LessSafeKey,
}
impl FieldCipher {
    /// Parse exactly 32 bytes as 64 hex characters, then derive a
    /// domain-separated AES key through HKDF-SHA256.
    ///
    /// # Errors
    /// Missing or invalid key material fails closed.
    pub fn from_hex(value: &str) -> Result<Self, UseCaseError> {
        let mut root = parse_root(value)?;
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, b"rdc:encryption:v1");
        let derived = salt.extract(&root);
        root.fill(0);
        let binding = [LABEL];
        let key = derived
            .expand(&binding, &aead::AES_256_GCM)
            .map_err(|_| UseCaseError::Unavailable)?;
        let mut material = [0u8; 32];
        key.fill(&mut material)
            .map_err(|_| UseCaseError::Unavailable)?;
        let unbound = aead::UnboundKey::new(&aead::AES_256_GCM, &material)
            .map_err(|_| UseCaseError::Unavailable)?;
        material.fill(0);
        Ok(Self {
            key: aead::LessSafeKey::new(unbound),
        })
    }

    /// Encrypt one bounded field, bound to its row UUID and column.
    ///
    /// # Errors
    /// Rejects oversized values or missing secure randomness.
    pub fn seal(
        &self,
        device_uuid: &str,
        field: &str,
        value: &str,
    ) -> Result<Vec<u8>, UseCaseError> {
        if value.len() > field_limit(field) {
            return Err(UseCaseError::InvalidInput);
        }
        let aad = format!("rdc:v1:{device_uuid}:{field}");
        let mut nonce = [0u8; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| UseCaseError::Unavailable)?;
        let mut plaintext = value.as_bytes().to_vec();
        self.key
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(aad.as_bytes()),
                &mut plaintext,
            )
            .map_err(|_| UseCaseError::Unavailable)?;
        let mut output = Vec::with_capacity(1 + NONCE_LEN + plaintext.len());
        output.push(VERSION);
        output.extend_from_slice(&nonce);
        output.extend_from_slice(&plaintext);
        Ok(output)
    }

    /// Fail-closed verification of the sealed row/column contents.
    ///
    /// # Errors
    /// Rejects missing, corrupted, transplanted or wrong-key ciphertext.
    pub fn open(
        &self,
        device_uuid: &str,
        field: &str,
        bytes: &[u8],
    ) -> Result<String, UseCaseError> {
        if bytes.len() < 1 + NONCE_LEN + TAG_LEN
            || bytes.len() > 1 + NONCE_LEN + field_limit(field) + TAG_LEN
            || bytes[0] != VERSION
        {
            return Err(UseCaseError::Unavailable);
        }
        let mut nonce = [0u8; NONCE_LEN];
        nonce.copy_from_slice(&bytes[1..=NONCE_LEN]);
        let aad = format!("rdc:v1:{device_uuid}:{field}");
        let mut sealed = bytes[1 + NONCE_LEN..].to_vec();
        let plaintext = self
            .key
            .open_in_place(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(aad.as_bytes()),
                &mut sealed,
            )
            .map_err(|_| UseCaseError::Unavailable)?;
        String::from_utf8(plaintext.to_vec()).map_err(|_| UseCaseError::Unavailable)
    }
}

fn field_limit(field: &str) -> usize {
    if field == "account-guidance" {
        65_536
    } else {
        128
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "a391e046372fc85062bb319dada1e852195eda8db93cf72b84591c7faab11f50";

    #[test]
    fn roundtrip_is_random_and_row_column_bound() -> Result<(), UseCaseError> {
        let cipher = FieldCipher::from_hex(KEY)?;
        let first = cipher.seal("device-a", "label", "private 🛰 label")?;
        let second = cipher.seal("device-a", "label", "private 🛰 label")?;
        assert_ne!(first, second);
        assert!(!first.windows(7).any(|bytes| bytes == b"private"));
        assert_eq!(cipher.open("device-a", "label", &first)?, "private 🛰 label");
        assert!(cipher.open("device-b", "label", &first).is_err());
        assert!(cipher.open("device-a", "architecture", &first).is_err());
        let other = FieldCipher::from_hex(&"f".repeat(64))?;
        assert!(other.open("device-a", "label", &first).is_err());
        Ok(())
    }

    #[test]
    fn invalid_key_and_tampering_are_rejected() -> Result<(), UseCaseError> {
        assert!(FieldCipher::from_hex("").is_err());
        assert!(FieldCipher::from_hex(&"0".repeat(63)).is_err());
        assert!(FieldCipher::from_hex(&"x".repeat(64)).is_err());
        let cipher = FieldCipher::from_hex(KEY)?;
        let mut sealed = cipher.seal("a", "label", "secret")?;
        sealed[14] ^= 1;
        assert!(cipher.open("a", "label", &sealed).is_err());
        assert!(cipher.open("a", "label", &[]).is_err());
        Ok(())
    }

    #[test]
    fn local_api_credential_uses_independent_subkey() -> Result<(), UseCaseError> {
        let bearer = local_api_token(KEY)?;
        assert_eq!(bearer.len(), 43);
        assert_ne!(bearer.as_bytes(), KEY.as_bytes());
        assert_eq!(bearer, local_api_token(KEY)?);
        assert_ne!(bearer, local_api_token(&"f".repeat(64))?);
        Ok(())
    }
}

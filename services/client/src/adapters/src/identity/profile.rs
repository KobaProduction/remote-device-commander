//! Versioned local identity document. Base64 is encoding, not encryption.
use super::{GeneratedIdentity, WINDOWS_KEY_PREFIX, decode_storage};
use crate::transport::normalize_server;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rcgen::PublicKeyData as _;
use remote_device_commander_domain::Error;
use rustls::pki_types::{CertificateSigningRequestDer, pem::PemObject};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};
use x509_parser::{certification_request::X509CertificationRequest, prelude::FromDer};
use zeroize::Zeroizing;

const MAX_DOCUMENT: u64 = 128 * 1024;
const MAX_KEY: u64 = 64 * 1024;
const MAX_CSR: u64 = 16 * 1024;
const VERSION: u32 = 1;

/// Single durable configuration, with no live session authority or debug representation.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdentityDocument {
    version: u32,
    server: String,
    device_uuid: String,
    private_key_base64: Zeroizing<String>,
    csr_base64: String,
    file_root: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    connection_paused: bool,
}

fn validate_identity(server: &str, device: &str) -> Result<(), Error> {
    let uuid = uuid::Uuid::parse_str(device).map_err(|_| Error::InvalidArgument)?;
    if uuid.is_nil() || uuid.to_string() != device || normalize_server(server)? != server {
        return Err(Error::InvalidArgument);
    }
    Ok(())
}

fn signing_key(decoded: &[u8]) -> Result<rcgen::KeyPair, Error> {
    let pem = std::str::from_utf8(decoded).map_err(|_| Error::Unauthenticated)?;
    rcgen::KeyPair::from_pkcs8_pem_and_sign_algo(pem, &rcgen::PKCS_ECDSA_P256_SHA256)
        .map_err(|_| Error::Unauthenticated)
}

fn validate_request(key: &rcgen::KeyPair, request: &[u8]) -> Result<(), Error> {
    let der = if request.starts_with(b"-----BEGIN") {
        CertificateSigningRequestDer::from_pem_slice(request).map_err(|_| Error::Unauthenticated)?
    } else {
        CertificateSigningRequestDer::from(request.to_vec())
    };
    let (remaining, parsed) =
        X509CertificationRequest::from_der(der.as_ref()).map_err(|_| Error::Unauthenticated)?;
    if !remaining.is_empty()
        || parsed.certification_request_info.subject_pki.raw != key.subject_public_key_info()
    {
        return Err(Error::Unauthenticated);
    }
    parsed
        .verify_signature()
        .map_err(|_| Error::Unauthenticated)
}

fn bounded_read(file: File, max: u64) -> Result<Zeroizing<Vec<u8>>, Error> {
    let meta = file.metadata().map_err(|_| Error::Io)?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > max {
        return Err(Error::InvalidArgument);
    }
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Io)?;
    if bytes.len() as u64 > max {
        return Err(Error::InvalidArgument);
    }
    Ok(bytes)
}

impl IdentityDocument {
    /// Generate a new stable identity for the chosen server.
    ///
    /// # Errors
    /// Invalid origins and cryptographic failures are rejected.
    pub fn generate(server: String, file_root: Option<PathBuf>) -> Result<Self, Error> {
        let identity = GeneratedIdentity::generate()?;
        let stored = identity.storage_bytes(&server)?;
        let document = Self {
            version: VERSION,
            server,
            device_uuid: identity.device_uuid,
            private_key_base64: Zeroizing::new(STANDARD.encode(&stored)),
            csr_base64: STANDARD.encode(identity.csr_pem.as_bytes()),
            file_root,
            connection_paused: false,
        };
        document.validate()?;
        Ok(document)
    }

    /// Read bounded data from a caller-checked private file.
    ///
    /// # Errors
    /// Rejects unknown schemas, invalid encodings, key or identity.
    pub fn read(file: File) -> Result<Self, Error> {
        let bytes = bounded_read(file, MAX_DOCUMENT)?;
        let value: Self = serde_json::from_slice(&bytes).map_err(|_| Error::InvalidArgument)?;
        value.validate()?;
        Ok(value)
    }

    /// Atomically publish a new file without replacing an existing identity.
    ///
    /// # Errors
    /// Returns I/O or conflict error; the temporary file is cleaned up on ordinary failure.
    pub fn publish(&self, path: &Path) -> Result<(), Error> {
        self.write_document(path, false)
    }

    /// Persists an explicit local connection pause/resume without changing identity.
    /// Caller must hold the exclusive runtime profile lock.
    ///
    /// # Errors
    /// Invalid identity or failed atomic replacement is reported.
    pub fn set_connection_paused(&mut self, path: &Path, paused: bool) -> Result<(), Error> {
        if self.connection_paused == paused {
            return Ok(());
        }
        self.connection_paused = paused;
        self.write_document(path, true)
    }

    /// Local connection intent, not a server-side grant or presence indication.
    #[must_use]
    pub const fn connection_paused(&self) -> bool {
        self.connection_paused
    }

    fn write_document(&self, path: &Path, replace: bool) -> Result<(), Error> {
        self.validate()?;
        let parent = path.parent().ok_or(Error::InvalidArgument)?;
        let mut temporary = tempfile::Builder::new()
            .prefix(".rdc-profile-")
            .tempfile_in(parent)
            .map_err(|_| Error::Io)?;
        serde_json::to_writer_pretty(temporary.as_file_mut(), self).map_err(|_| Error::Io)?;
        temporary.as_file().sync_all().map_err(|_| Error::Io)?;
        let published = if replace {
            temporary.persist(path)
        } else {
            temporary.persist_noclobber(path)
        };
        published.map_err(|error| {
            if error.error.kind() == std::io::ErrorKind::AlreadyExists {
                Error::TransferConflict
            } else {
                Error::Io
            }
        })?;
        // Persist the directory entry after publishing the profile.
        #[cfg(unix)]
        File::open(parent)
            .and_then(|dir| dir.sync_all())
            .map_err(|_| Error::Io)?;
        Ok(())
    }

    fn validate(&self) -> Result<(), Error> {
        if self.version != VERSION {
            return Err(Error::InvalidArgument);
        }
        validate_identity(&self.server, &self.device_uuid)?;
        let stored = self.stored_key()?;
        if cfg!(windows) && !stored.starts_with(WINDOWS_KEY_PREFIX) {
            return Err(Error::Unauthenticated);
        }
        let decoded = decode_storage(&stored, &self.server, &self.device_uuid)?;
        let pair = signing_key(&decoded)?;
        validate_request(&pair, &self.csr()?)
    }

    /// The stable server endpoint.
    #[must_use]
    pub fn server(&self) -> &str {
        &self.server
    }
    /// The stable UUID string.
    #[must_use]
    pub fn device_uuid(&self) -> &str {
        &self.device_uuid
    }
    /// Explicit file root, if configured; otherwise launch directory.
    #[must_use]
    pub fn file_root(&self) -> Option<&Path> {
        self.file_root.as_deref()
    }
    /// Decode protected key bytes without displaying them.
    ///
    /// # Errors
    /// Invalid or oversized base64 is rejected.
    pub fn stored_key(&self) -> Result<Zeroizing<Vec<u8>>, Error> {
        let bytes = Zeroizing::new(
            STANDARD
                .decode(self.private_key_base64.as_bytes())
                .map_err(|_| Error::InvalidArgument)?,
        );
        if bytes.is_empty() || bytes.len() as u64 > MAX_KEY {
            return Err(Error::InvalidArgument);
        }
        Ok(bytes)
    }

    /// Decode the public request for pairing.
    ///
    /// # Errors
    /// Invalid or oversized base64 is rejected.
    pub fn csr(&self) -> Result<Vec<u8>, Error> {
        let bytes = STANDARD
            .decode(&self.csr_base64)
            .map_err(|_| Error::InvalidArgument)?;
        if bytes.is_empty() || bytes.len() as u64 > MAX_CSR {
            return Err(Error::InvalidArgument);
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SERVER: &str = "wss://fixture.invalid/device/v1/connect";

    #[test]
    fn rejects_csr_from_another_valid_identity() -> Result<(), Error> {
        let mut document = IdentityDocument::generate(SERVER.into(), None)?;
        let other = GeneratedIdentity::generate()?;
        document.csr_base64 = STANDARD.encode(other.csr_pem.as_bytes());
        assert!(document.validate().is_err());
        Ok(())
    }

    #[test]
    fn rejects_invalid_signed_request_before_publication() -> Result<(), Error> {
        let mut document = IdentityDocument::generate(SERVER.into(), None)?;
        document.csr_base64 = STANDARD.encode(b"not-a-signed-request");
        assert!(document.validate().is_err());
        Ok(())
    }
}

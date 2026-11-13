//! Opened-directory file capability; no ambient path joins for device requests.

use cap_std::fs::{Dir, File, OpenOptions};
use rdc_client_domain::{Error, TransferUuid};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path};
use std::time::{Duration, Instant};

const MAX_CHUNK: usize = 256 * 1024;
const MAX_FILE: u64 = 64 * 1024 * 1024;

struct Upload {
    parent: Dir,
    file: Option<File>,
    temporary: String,
    destination: String,
    declared: u64,
    digest: [u8; 32],
    acknowledged: u64,
    overwrite: bool,
    touched: Instant,
}
impl Drop for Upload {
    fn drop(&mut self) {
        self.file.take();
        let _ = self.parent.remove_file(&self.temporary);
    }
}

/// Root-confined bounded transfer store. Live checkpoints never survive a boot.
pub struct Files {
    root: Dir,
    uploads: BTreeMap<TransferUuid, Upload>,
}

fn relative(path: &str) -> Result<&Path, Error> {
    if path.is_empty() || path.len() > 4096 || path.contains(['\0', ':', '\\']) {
        return Err(Error::InvalidArgument);
    }
    let path = Path::new(path);
    if path
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(Error::InvalidArgument);
    }
    Ok(path)
}

impl Files {
    /// Open an operator-configured root once at startup through a capability API.
    ///
    /// # Errors
    /// Returns a typed failure for invalid input, denied policy or an unsuccessful adapter operation.
    pub fn open(root: &Path) -> Result<Self, Error> {
        let root =
            Dir::open_ambient_dir(root, cap_std::ambient_authority()).map_err(|_| Error::Io)?;
        Ok(Self {
            root,
            uploads: BTreeMap::new(),
        })
    }
    /// Begin one bounded binary upload with size/hash and explicit overwrite policy.
    ///
    /// # Errors
    /// Returns a typed failure for invalid input, denied policy or an unsuccessful adapter operation.
    pub fn begin_upload(
        &mut self,
        path: &str,
        declared: u64,
        digest: [u8; 32],
        overwrite: bool,
    ) -> Result<TransferUuid, Error> {
        self.expire();
        if declared > MAX_FILE || self.uploads.len() >= 4 {
            return Err(Error::ResourceExhausted);
        }
        let path = relative(path)?;
        let destination = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(Error::InvalidArgument)?
            .to_owned();
        let parent = match path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            Some(parent) => self.root.open_dir(parent),
            None => self.root.try_clone(),
        }
        .map_err(|_| Error::Io)?;
        if !overwrite && parent.try_exists(&destination).map_err(|_| Error::Io)? {
            return Err(Error::TransferConflict);
        }
        let transfer = TransferUuid::new(*uuid::Uuid::new_v4().as_bytes())?;
        let temporary = format!(".rdc-upload-{}", uuid::Uuid::from_bytes(transfer.bytes()));
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        let file = parent
            .open_with(&temporary, &options)
            .map_err(|_| Error::Io)?;
        self.uploads.insert(
            transfer,
            Upload {
                parent,
                file: Some(file),
                temporary,
                destination,
                declared,
                digest,
                acknowledged: 0,
                overwrite,
                touched: Instant::now(),
            },
        );
        Ok(transfer)
    }
    /// Append or verify one identical acknowledged duplicate bounded chunk.
    ///
    /// # Errors
    /// Returns a typed failure for invalid input, denied policy or an unsuccessful adapter operation.
    pub fn write_chunk(
        &mut self,
        transfer: TransferUuid,
        offset: u64,
        data: &[u8],
    ) -> Result<u64, Error> {
        self.expire();
        if data.len() > MAX_CHUNK {
            return Err(Error::ResourceExhausted);
        }
        let upload = self
            .uploads
            .get_mut(&transfer)
            .ok_or(Error::SessionNotFound)?;
        let end = offset
            .checked_add(data.len() as u64)
            .ok_or(Error::InvalidArgument)?;
        if end > upload.declared || offset > upload.acknowledged {
            return Err(Error::InvalidArgument);
        }
        let file = upload.file.as_mut().ok_or(Error::SessionNotFound)?;
        file.seek(SeekFrom::Start(offset)).map_err(|_| Error::Io)?;
        if offset < upload.acknowledged {
            if end > upload.acknowledged {
                return Err(Error::TransferConflict);
            }
            let mut previous = vec![0; data.len()];
            file.read_exact(&mut previous).map_err(|_| Error::Io)?;
            if previous != data {
                return Err(Error::TransferConflict);
            }
        } else {
            file.write_all(data)
                .map_err(|_| Error::OutcomeIndeterminate)?;
            file.sync_data().map_err(|_| Error::OutcomeIndeterminate)?;
            upload.acknowledged = end;
        }
        upload.touched = Instant::now();
        Ok(upload.acknowledged)
    }
    /// Verify size/hash before same-filesystem publication. No success on IO errors.
    ///
    /// # Errors
    /// Returns a typed failure for invalid input, denied policy or an unsuccessful adapter operation.
    pub fn complete_upload(&mut self, transfer: TransferUuid) -> Result<(), Error> {
        self.expire();
        let mut upload = self
            .uploads
            .remove(&transfer)
            .ok_or(Error::SessionNotFound)?;
        if upload.acknowledged != upload.declared {
            return Err(Error::IntegrityMismatch);
        }
        let mut file = upload.file.take().ok_or(Error::SessionNotFound)?;
        file.seek(SeekFrom::Start(0)).map_err(|_| Error::Io)?;
        let mut digest = Sha256::new();
        let mut buffer = [0; 8192];
        loop {
            let count = file.read(&mut buffer).map_err(|_| Error::Io)?;
            if count == 0 {
                break;
            }
            digest.update(&buffer[..count]);
        }
        if <[u8; 32]>::from(digest.finalize()) != upload.digest {
            return Err(Error::IntegrityMismatch);
        }
        file.sync_all().map_err(|_| Error::Io)?;
        drop(file);
        if upload.overwrite {
            upload
                .parent
                .rename(&upload.temporary, &upload.parent, &upload.destination)
                .map_err(|_| Error::OutcomeIndeterminate)?;
        } else {
            // Atomic no-clobber publication: an intervening creator wins safely.
            upload
                .parent
                .hard_link(&upload.temporary, &upload.parent, &upload.destination)
                .map_err(|_| Error::TransferConflict)?;
        }
        Ok(())
    }
    /// Read a bounded binary range through the opened root handle.
    ///
    /// # Errors
    /// Returns a typed failure for invalid input, denied policy or an unsuccessful adapter operation.
    pub fn read(&self, path: &str, offset: u64, maximum: usize) -> Result<Vec<u8>, Error> {
        if maximum == 0 || maximum > MAX_CHUNK {
            return Err(Error::InvalidArgument);
        }
        let mut file = self.root.open(relative(path)?).map_err(|_| Error::Io)?;
        let metadata = file.metadata().map_err(|_| Error::Io)?;
        if !metadata.is_file() || offset > metadata.len() {
            return Err(Error::InvalidArgument);
        }
        file.seek(SeekFrom::Start(offset)).map_err(|_| Error::Io)?;
        let mut bytes = Vec::new();
        file.take(maximum as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| Error::Io)?;
        Ok(bytes)
    }
    /// Cancel only a known owned upload and remove its temporary file.
    ///
    /// # Errors
    /// Returns a typed failure for invalid input, denied policy or an unsuccessful adapter operation.
    pub fn cancel(&mut self, transfer: TransferUuid) -> Result<(), Error> {
        self.uploads
            .remove(&transfer)
            .ok_or(Error::SessionNotFound)?;
        Ok(())
    }
    fn expire(&mut self) {
        self.uploads
            .retain(|_, upload| upload.touched.elapsed() < Duration::from_mins(15));
    }
}

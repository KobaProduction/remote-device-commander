//! Opened-directory file capability; no ambient path joins for device requests.

use cap_std::{
    fs::{Dir, File, OpenOptions},
    time::SystemTime,
};
use remote_device_commander_domain::{Error, TransferUuid};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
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

struct Download {
    file: File,
    size: u64,
    digest: [u8; 32],
    last_modified: Option<SystemTime>,
    touched: Instant,
}

/// Root-confined bounded transfer store. Live checkpoints never survive a boot.
pub struct Files {
    root: Dir,
    private_directory: Option<PathBuf>,
    uploads: BTreeMap<TransferUuid, Upload>,
    downloads: BTreeMap<TransferUuid, Download>,
}

fn fingerprint(file: &mut File) -> Result<[u8; 32], Error> {
    file.seek(SeekFrom::Start(0)).map_err(|_| Error::Io)?;
    let mut sha = Sha256::new();
    let mut buffer = [0u8; 8192];
    loop {
        let read = file.read(&mut buffer).map_err(|_| Error::Io)?;
        if read == 0 {
            return Ok(sha.finalize().into());
        }
        sha.update(&buffer[..read]);
    }
}

fn verify_source(download: &Download) -> Result<(), Error> {
    let current = download.file.metadata().map_err(|_| Error::Io)?;
    if !current.is_file()
        || current.len() != download.size
        || (download.last_modified.is_some() && current.modified().ok() != download.last_modified)
    {
        return Err(Error::IntegrityMismatch);
    }
    Ok(())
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

fn path_within(path: &Path, prefix: &Path) -> bool {
    #[cfg(windows)]
    {
        let mut candidate = path.components();
        prefix.components().all(|part| {
            candidate.next().is_some_and(|other| {
                other.as_os_str().to_string_lossy().to_lowercase()
                    == part.as_os_str().to_string_lossy().to_lowercase()
            })
        })
    }
    #[cfg(not(windows))]
    {
        path.starts_with(prefix)
    }
}

impl Files {
    /// Open an operator-configured root once at startup through a capability API.
    ///
    /// # Errors
    /// Returns a typed failure for invalid input, denied policy or an unsuccessful adapter operation.
    pub fn open(root: &Path) -> Result<Self, Error> {
        Self::open_with_profile(root, None)
    }

    /// Open a transfer root while protecting nested runtime identity and metadata.
    /// The reserved legacy `files/` subtree contains user data, not profile metadata.
    /// This does not sandbox terminal commands, which retain the client's OS privileges.
    ///
    /// # Errors
    /// Rejects inaccessible directories and using the private profile itself as a transfer root.
    pub fn open_with_profile(root: &Path, profile: Option<&Path>) -> Result<Self, Error> {
        let canonical = std::fs::canonicalize(root).map_err(|_| Error::Io)?;
        let private_directory = profile
            .map(|path| std::fs::canonicalize(path).map_err(|_| Error::Io))
            .transpose()?
            .and_then(|path| path.strip_prefix(&canonical).ok().map(Path::to_path_buf));
        if private_directory
            .as_ref()
            .is_some_and(|path| path.as_os_str().is_empty())
        {
            return Err(Error::InvalidArgument);
        }
        let root = Dir::open_ambient_dir(&canonical, cap_std::ambient_authority())
            .map_err(|_| Error::Io)?;
        Ok(Self {
            root,
            private_directory,
            uploads: BTreeMap::new(),
            downloads: BTreeMap::new(),
        })
    }
    fn check_private(&self, path: &Path) -> Result<(), Error> {
        if self.private_directory.as_ref().is_some_and(|private| {
            path_within(path, private) && !path_within(path, &private.join("files"))
        }) {
            return Err(Error::InvalidArgument);
        }
        Ok(())
    }

    fn checked_existing(&self, value: &str) -> Result<PathBuf, Error> {
        let path = relative(value)?;
        self.check_private(path)?;
        let resolved = self.root.canonicalize(path).map_err(|_| Error::Io)?;
        self.check_private(&resolved)?;
        Ok(resolved)
    }

    fn upload_parent(&self, path: &Path) -> Result<Dir, Error> {
        self.check_private(path)?;
        let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        else {
            return self.root.try_clone().map_err(|_| Error::Io);
        };
        let resolved = self.root.canonicalize(parent).map_err(|_| Error::Io)?;
        self.check_private(&resolved)?;
        self.root.open_dir(resolved).map_err(|_| Error::Io)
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
        if declared > MAX_FILE || self.uploads.len() + self.downloads.len() >= 4 {
            return Err(Error::ResourceExhausted);
        }
        let path = relative(path)?;
        let destination = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(Error::InvalidArgument)?
            .to_owned();
        let parent = self.upload_parent(path)?;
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
                .map_err(|error| match error.kind() {
                    std::io::ErrorKind::AlreadyExists => Error::TransferConflict,
                    _ => Error::OutcomeIndeterminate,
                })?;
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
        let mut file = self
            .root
            .open(self.checked_existing(path)?)
            .map_err(|_| Error::Io)?;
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
    /// Pin one root-confined file handle and its bounded content fingerprint.
    /// The opened file remains associated with the transfer UUID until
    /// completion, cancellation or expiry, including after a path rename.
    ///
    /// # Errors
    /// Rejects paths outside the root, non-files, oversized sources and I/O errors.
    pub fn begin_download(&mut self, path: &str) -> Result<(TransferUuid, u64, [u8; 32]), Error> {
        self.expire();
        if self.downloads.len() + self.uploads.len() >= 4 {
            return Err(Error::ResourceExhausted);
        }
        let mut file = self
            .root
            .open(self.checked_existing(path)?)
            .map_err(|_| Error::Io)?;
        let metadata = file.metadata().map_err(|_| Error::Io)?;
        if !metadata.is_file() || metadata.len() > MAX_FILE {
            return Err(Error::ResourceExhausted);
        }
        let size = metadata.len();
        let last_modified = metadata.modified().ok();
        let digest = fingerprint(&mut file)?;
        let after = file.metadata().map_err(|_| Error::Io)?;
        if after.len() != size
            || (last_modified.is_some() && after.modified().ok() != last_modified)
        {
            return Err(Error::IntegrityMismatch);
        }
        file.seek(SeekFrom::Start(0)).map_err(|_| Error::Io)?;
        let transfer = TransferUuid::new(*uuid::Uuid::new_v4().as_bytes())?;
        self.downloads.insert(
            transfer,
            Download {
                file,
                size,
                digest,
                last_modified,
                touched: Instant::now(),
            },
        );
        Ok((transfer, size, digest))
    }

    /// Inspect an active pinned upload without exposing its file descriptor.
    ///
    /// # Errors
    /// Rejects an expired or unknown transfer.
    pub fn upload_status(&mut self, transfer: TransferUuid) -> Result<(u64, [u8; 32], u64), Error> {
        self.expire();
        let upload = self.uploads.get(&transfer).ok_or(Error::SessionNotFound)?;
        Ok((upload.declared, upload.digest, upload.acknowledged))
    }

    /// Inspect the pinned immutable download metadata, without exposing the
    /// file path or creating an ambient filesystem handle.
    ///
    /// # Errors
    /// Rejects an unknown, expired or already cancelled file transfer.
    pub fn download_status(&mut self, transfer: TransferUuid) -> Result<(u64, [u8; 32]), Error> {
        self.expire();
        let download = self
            .downloads
            .get(&transfer)
            .ok_or(Error::SessionNotFound)?;
        verify_source(download)?;
        Ok((download.size, download.digest))
    }

    /// Read a bounded window from exactly the handle selected by the transfer.
    /// A changed source fails explicitly; it is never silently restarted.
    ///
    /// # Errors
    /// Rejects unknown transfers, invalid offsets, changed sources and I/O.
    pub fn read_download_chunk(
        &mut self,
        transfer: TransferUuid,
        offset: u64,
        maximum: usize,
    ) -> Result<(Vec<u8>, bool), Error> {
        self.expire();
        if !(1..=MAX_CHUNK).contains(&maximum) {
            return Err(Error::InvalidArgument);
        }
        let download = self
            .downloads
            .get_mut(&transfer)
            .ok_or(Error::SessionNotFound)?;
        if offset > download.size {
            return Err(Error::InvalidArgument);
        }
        verify_source(download)?;
        download
            .file
            .seek(SeekFrom::Start(offset))
            .map_err(|_| Error::Io)?;
        let mut bytes = Vec::new();
        (&mut download.file)
            .take(maximum as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| Error::Io)?;
        verify_source(download)?;
        download.touched = Instant::now();
        let end = offset
            .checked_add(bytes.len() as u64)
            .ok_or(Error::InvalidArgument)?;
        Ok((bytes, end == download.size))
    }

    /// Recheck the complete pinned source fingerprint before final success.
    ///
    /// # Errors
    /// Rejects missing or mutated downloads.
    pub fn complete_download(&mut self, transfer: TransferUuid) -> Result<(), Error> {
        self.expire();
        let mut download = self
            .downloads
            .remove(&transfer)
            .ok_or(Error::SessionNotFound)?;
        verify_source(&download)?;
        if fingerprint(&mut download.file)? != download.digest {
            return Err(Error::IntegrityMismatch);
        }
        Ok(())
    }

    /// Cancel a known upload or download and release its owned handle.
    ///
    /// # Errors
    /// Returns a typed failure for invalid input, denied policy or an unsuccessful adapter operation.
    pub fn cancel(&mut self, transfer: TransferUuid) -> Result<(), Error> {
        if self.uploads.remove(&transfer).is_none() && self.downloads.remove(&transfer).is_none() {
            return Err(Error::SessionNotFound);
        }
        Ok(())
    }
    fn expire(&mut self) {
        self.uploads
            .retain(|_, upload| upload.touched.elapsed() < Duration::from_mins(15));
        self.downloads
            .retain(|_, download| download.touched.elapsed() < Duration::from_mins(15));
    }
}

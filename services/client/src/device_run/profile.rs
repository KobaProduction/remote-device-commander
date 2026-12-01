//! Runtime profile loading only. Installers and pairing/provisioning own
//! creation of the executable, directories, and approved identity.
use rdc_client_domain::Error;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

const MAX_PROFILE_BYTES: u64 = 4096;

pub(super) struct Profile {
    pub(super) server: String,
    pub(super) device_uuid: String,
    pub(super) key: PathBuf,
    pub(super) root: PathBuf,
    // Keep an OS lock for the entire runtime; the empty lock file is harmless
    // after exit or crash and must not be deleted to recover a stale lock.
    pub(super) lock: ProfileLock,
}

pub(super) struct ProfileLock(File);

impl Drop for ProfileLock {
    fn drop(&mut self) {
        // Release the OS lock explicitly. A transient fork may still hold a
        // duplicate descriptor even after this runtime closes its own handle.
        let _ = self.0.unlock();
    }
}

fn io_error(error: &std::io::Error) -> Error {
    if error.kind() == ErrorKind::NotFound {
        Error::Unauthenticated
    } else {
        Error::Io
    }
}

fn absolute_environment(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|value| value.is_absolute())
}

fn user_directory() -> Result<PathBuf, Error> {
    #[cfg(windows)]
    let base = absolute_environment("LOCALAPPDATA");
    #[cfg(not(windows))]
    let base = absolute_environment("XDG_DATA_HOME")
        .or_else(|| absolute_environment("HOME").map(|home| home.join(".local/share")));
    base.map(|path| path.join("rdc-client"))
        .ok_or(Error::InvalidArgument)
}

fn portable_directory(executable: &Path) -> Result<PathBuf, Error> {
    executable
        .parent()
        .filter(|parent| parent.is_absolute())
        .map(|parent| parent.join("rdc-data"))
        .ok_or(Error::InvalidArgument)
}

fn selected_directory(portable: bool, explicit: Option<&str>) -> Result<PathBuf, Error> {
    match (portable, explicit) {
        (true, Some(_)) | (_, Some("")) => Err(Error::InvalidArgument),
        (false, Some(path)) => Ok(PathBuf::from(path)),
        (true, None) => portable_directory(&std::env::current_exe().map_err(|_| Error::Io)?),
        (false, None) => user_directory(),
    }
}

fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Reject junctions and other reparse points as well as symlinks.
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn check_permissions(metadata: &Metadata, private: bool) -> Result<(), Error> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let forbidden = if private { 0o077 } else { 0o022 };
        if metadata.mode() & forbidden != 0 {
            return Err(Error::Unauthenticated);
        }
    }
    // Windows ACLs are provisioned by the operator/installer. Metadata alone
    // does not establish DACL protection; Windows profile acceptance remains
    // separate from the Unix permission checks.
    #[cfg(not(unix))]
    let _ = (metadata, private);
    Ok(())
}

fn checked_path(path: &Path, directory: bool, private: bool) -> Result<Metadata, Error> {
    let metadata = fs::symlink_metadata(path).map_err(|error| io_error(&error))?;
    if is_link(&metadata)
        || (directory && !metadata.is_dir())
        || (!directory && !metadata.is_file())
    {
        return Err(Error::InvalidArgument);
    }
    check_permissions(&metadata, private)?;
    Ok(metadata)
}

fn read_profile(path: &Path) -> Result<String, Error> {
    checked_path(path, false, false)?;
    let file = File::open(path).map_err(|error| io_error(&error))?;
    let metadata = file.metadata().map_err(|_| Error::Io)?;
    check_permissions(&metadata, false)?;
    if !metadata.is_file() || metadata.len() > MAX_PROFILE_BYTES {
        return Err(Error::InvalidArgument);
    }
    let mut text = String::new();
    file.take(MAX_PROFILE_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|_| Error::InvalidArgument)?;
    if text.len() as u64 > MAX_PROFILE_BYTES {
        return Err(Error::InvalidArgument);
    }
    Ok(text)
}

fn parse_profile(text: &str) -> Result<(String, String), Error> {
    let mut server = None;
    let mut device = None;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (name, value) = line.split_once('=').ok_or(Error::InvalidArgument)?;
        if value.is_empty() || value.contains(['\0', '\n', '\r']) {
            return Err(Error::InvalidArgument);
        }
        let slot = match name {
            "RDC_SERVER" => &mut server,
            "RDC_DEVICE_UUID" => &mut device,
            _ => return Err(Error::InvalidArgument),
        };
        if slot.replace(value.to_owned()).is_some() {
            return Err(Error::InvalidArgument);
        }
    }
    Ok((
        server.ok_or(Error::InvalidArgument)?,
        device.ok_or(Error::InvalidArgument)?,
    ))
}

fn lock_profile(directory: &Path) -> Result<ProfileLock, Error> {
    let path = directory.join("runtime.lock");
    match fs::symlink_metadata(&path) {
        Ok(metadata) => {
            if is_link(&metadata) || !metadata.is_file() {
                return Err(Error::InvalidArgument);
            }
            check_permissions(&metadata, true)?;
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(_) => return Err(Error::Io),
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path).map_err(|_| Error::Io)?;
    let metadata = file.metadata().map_err(|_| Error::Io)?;
    if !metadata.is_file() {
        return Err(Error::InvalidArgument);
    }
    check_permissions(&metadata, true)?;
    file.try_lock().map_err(|error| match error {
        fs::TryLockError::WouldBlock => Error::ResourceExhausted,
        fs::TryLockError::Error(_) => Error::Io,
    })?;
    Ok(ProfileLock(file))
}

pub(super) fn load(
    portable: bool,
    data_dir: Option<&str>,
    config: Option<&str>,
) -> Result<Profile, Error> {
    let directory = selected_directory(portable, data_dir)?;
    checked_path(&directory, true, true)?;
    let directory = fs::canonicalize(directory).map_err(|_| Error::Io)?;
    let key = directory.join("device.key");
    checked_path(&key, false, true)?;
    let root = directory.join("files");
    checked_path(&root, true, false)?;
    let config = config.map_or_else(|| directory.join("device.env"), PathBuf::from);
    let (server, device_uuid) = parse_profile(&read_profile(&config)?)?;
    let lock = lock_profile(&directory)?;
    Ok(Profile {
        server,
        device_uuid,
        key,
        root,
        lock,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_profile_is_data_not_a_shell_script() {
        assert_eq!(
            parse_profile(
                "# test\r\nRDC_SERVER=wss://fixture.invalid/device/v1/connect\r\nRDC_DEVICE_UUID=fixture\r\n"
            ),
            Ok((
                "wss://fixture.invalid/device/v1/connect".into(),
                "fixture".into()
            ))
        );
        for malformed in [
            "RDC_SERVER=one\nRDC_SERVER=two\nRDC_DEVICE_UUID=fixture",
            "RDC_SERVER=one\nRDC_DEVICE_UUID=fixture\nRDC_ENABLE_HTTP_PROXY=true",
            "export RDC_SERVER=one\nRDC_DEVICE_UUID=fixture",
            "RDC_SERVER=\nRDC_DEVICE_UUID=fixture",
            "RDC_SERVER=one",
        ] {
            assert_eq!(parse_profile(malformed), Err(Error::InvalidArgument));
        }
    }

    #[test]
    fn portable_state_is_relative_to_executable_not_working_directory() {
        let executable = if cfg!(windows) {
            PathBuf::from(r"C:\fixture\rdc-client.exe")
        } else {
            PathBuf::from("/fixture/rdc-client")
        };
        assert_eq!(
            portable_directory(&executable),
            Ok(executable
                .parent()
                .map_or_else(PathBuf::new, |path| path.join("rdc-data")))
        );
        assert_eq!(
            selected_directory(true, Some("other")),
            Err(Error::InvalidArgument)
        );
        assert_eq!(
            selected_directory(false, Some("")),
            Err(Error::InvalidArgument)
        );
    }
}

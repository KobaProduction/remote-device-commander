//! Runtime profile loading and native local identity preparation.
//! Installers own executable placement; the server alone approves device access.
use rdc_client_adapters::identity::profile::IdentityDocument;
use rdc_client_domain::Error;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{BufRead, ErrorKind, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

const MAX_PROFILE_BYTES: u64 = 4096;

pub(super) struct Profile {
    pub(super) server: String,
    pub(super) device_uuid: String,
    pub(super) key: KeySource,
    pub(super) directory: PathBuf,
    pub(super) root: PathBuf,
    pub(super) fresh: bool,
    // Keep an OS lock for the entire runtime; the empty lock file is harmless
    // after exit or crash and must not be deleted to recover a stale lock.
    pub(super) lock: ProfileLock,
}

pub(super) enum KeySource {
    Separate(PathBuf),
    Document {
        path: PathBuf,
        document: Box<IdentityDocument>,
    },
}

impl KeySource {
    pub(super) fn path(&self) -> &Path {
        match self {
            Self::Separate(path) | Self::Document { path, .. } => path,
        }
    }

    pub(super) fn legacy_provisioned(&self) -> bool {
        match self {
            Self::Separate(path) => !path.with_file_name("device.csr").exists(),
            Self::Document { document, .. } => document.legacy_provisioned(),
        }
    }

    pub(super) fn connection_paused(&self) -> bool {
        match self {
            Self::Separate(_) => false,
            Self::Document { document, .. } => document.connection_paused(),
        }
    }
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
    if is_link(metadata) {
        return Err(Error::InvalidArgument);
    }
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
    let _ = private;
    Ok(())
}

fn checked_path(path: &Path, directory: bool, private: bool) -> Result<Metadata, Error> {
    let metadata = fs::symlink_metadata(path).map_err(|error| io_error(&error))?;
    if (directory && !metadata.is_dir()) || (!directory && !metadata.is_file()) {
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
    open_profile_lock(directory, true)
}

fn open_profile_lock(directory: &Path, create: bool) -> Result<ProfileLock, Error> {
    let path = directory.join("runtime.lock");
    match fs::symlink_metadata(&path) {
        Ok(metadata) => {
            if !metadata.is_file() {
                return Err(Error::InvalidArgument);
            }
            check_permissions(&metadata, true)?;
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(_) => return Err(Error::Io),
    }
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create(create)
        .truncate(false);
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

fn create_directory(path: &Path, recursive: bool) -> Result<(), Error> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(recursive);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path).map_err(|_| Error::Io)
}

fn directory_root(path: &Path) -> Result<PathBuf, Error> {
    let path = fs::canonicalize(path).map_err(|_| Error::InvalidArgument)?;
    if !path.is_dir() {
        return Err(Error::InvalidArgument);
    }
    Ok(path)
}

fn selected_root(
    directory: &Path,
    configured: Option<&Path>,
    override_root: Option<&Path>,
) -> Result<PathBuf, Error> {
    if let Some(path) = override_root {
        return directory_root(path);
    }
    if let Some(path) = configured {
        return directory_root(&directory.join(path));
    }
    directory_root(&std::env::current_dir().map_err(|_| Error::Io)?)
}

fn open_private(path: &Path) -> Result<File, Error> {
    checked_path(path, false, true)?;
    let file = File::open(path).map_err(|error| io_error(&error))?;
    check_permissions(&file.metadata().map_err(|_| Error::Io)?, true)?;
    Ok(file)
}

fn optional_file(path: &Path) -> Result<Option<File>, Error> {
    match fs::symlink_metadata(path) {
        Ok(_) => {
            checked_path(path, false, false)?;
            Ok(Some(File::open(path).map_err(|_| Error::Io)?))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(Error::Io),
    }
}

fn verify_server(expected: Option<&str>, actual: &str) -> Result<(), Error> {
    if expected.is_some_and(|server| server != actual) {
        Err(Error::InvalidArgument)
    } else {
        Ok(())
    }
}

fn from_document(
    directory: PathBuf,
    path: PathBuf,
    document: IdentityDocument,
    lock: ProfileLock,
    fresh: bool,
    override_root: Option<&Path>,
) -> Result<Profile, Error> {
    let root = selected_root(&directory, document.file_root(), override_root)?;
    Ok(Profile {
        server: document.server().to_owned(),
        device_uuid: document.device_uuid().to_owned(),
        key: KeySource::Document {
            path,
            document: Box::new(document),
        },
        directory,
        root,
        fresh,
        lock,
    })
}

fn legacy_service(
    directory: PathBuf,
    config: &Path,
    lock: ProfileLock,
    override_root: Option<&Path>,
) -> Result<Profile, Error> {
    let (server, device_uuid) = parse_profile(&read_profile(config)?)?;
    let key = directory.join("device.key");
    checked_path(&key, false, true)?;
    let root = directory.join("files");
    checked_path(&root, true, false)?;
    let root = selected_root(&directory, Some(&root), override_root)?;
    Ok(Profile {
        server,
        device_uuid,
        key: KeySource::Separate(key),
        directory,
        root,
        fresh: false,
        lock,
    })
}

fn migrate_legacy(
    directory: PathBuf,
    legacy: &Path,
    lock: ProfileLock,
    expected_server: Option<&str>,
    override_root: Option<&Path>,
) -> Result<Profile, Error> {
    let (server, device_uuid) = parse_profile(&read_profile(legacy)?)?;
    verify_server(expected_server, &server)?;
    // Preserve the existing file capability rather than silently broadening it.
    let old_root = directory.join("files");
    checked_path(&old_root, true, false)?;
    selected_root(&directory, Some(Path::new("files")), override_root)?;
    let key = directory.join("device.key");
    let csr = directory.join("device.csr");
    let public = optional_file(&csr)?;
    let had_csr = public.is_some();
    let document = IdentityDocument::migrate(
        server,
        device_uuid,
        open_private(&key)?,
        public,
        Some(PathBuf::from("files")),
    )?;
    let path = directory.join("device.json");
    document.publish(&path)?;
    // Read back and validate the atomically published document before discarding
    // redundant native-profile files. Never remove the old user file root.
    let persisted = IdentityDocument::read(open_private(&path)?)?;
    if persisted.device_uuid() != document.device_uuid()
        || persisted.server() != document.server()
        || persisted.stored_key()?.as_slice() != document.stored_key()?.as_slice()
        || persisted.csr()? != document.csr()?
    {
        return Err(Error::IntegrityMismatch);
    }
    // Only remove the owned native configuration, never the administrator's
    // external service configuration. The service user cannot own that file.
    let native_config = (legacy == directory.join("device.env")).then(|| legacy.to_path_buf());
    for old in [native_config, Some(key), had_csr.then_some(csr)]
        .into_iter()
        .flatten()
    {
        if fs::remove_file(&old).is_err() {
            eprintln!(
                "[config] Migrated profile; redundant legacy file retained: {}",
                old.display()
            );
        }
    }
    eprintln!("[config] Migrated native identity to {}", path.display());
    from_document(directory, path, persisted, lock, false, override_root)
}

fn prepare_new(
    directory: PathBuf,
    lock: ProfileLock,
    server: String,
    override_root: Option<&Path>,
) -> Result<Profile, Error> {
    let explicit = override_root.map(directory_root).transpose()?;
    let document = IdentityDocument::generate(server, explicit)?;
    // Resolve the working/file directory before publishing credentials.
    selected_root(&directory, document.file_root(), None)?;
    let path = directory.join("device.json");
    document.publish(&path)?;
    from_document(directory, path, document, lock, true, override_root)
}

fn exists(path: &Path) -> Result<bool, Error> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(Error::Io),
    }
}

fn empty_profile(directory: &Path, override_root: Option<&Path>) -> Result<bool, Error> {
    let prepared_root = directory.join("files");
    let selected = override_root.map(directory_root).transpose()?;
    for entry in fs::read_dir(directory).map_err(|_| Error::Io)? {
        let entry = entry.map_err(|_| Error::Io)?;
        if entry.file_name() == "runtime.lock" {
            continue;
        }
        #[cfg(windows)]
        if entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_prefix("device.revoked."))
            .is_some_and(|id| super::wire_terminal::parse_device_uuid(id).is_ok())
        {
            checked_path(&entry.path(), false, true)?;
            continue;
        }
        // External package preparation creates one empty, private work
        // directory. Only an explicit choice of that directory permits it.
        if entry.path() == prepared_root && selected.as_ref() == Some(&prepared_root) {
            checked_path(&prepared_root, true, true)?;
            if fs::read_dir(&prepared_root)
                .map_err(|_| Error::Io)?
                .next()
                .is_none()
            {
                continue;
            }
        }
        return Ok(false);
    }
    Ok(true)
}

fn load_explicit_config(
    directory: PathBuf,
    lock: ProfileLock,
    config: &Path,
    legacy_config: Option<&Path>,
    override_root: Option<&Path>,
) -> Result<Profile, Error> {
    let path = directory.join("device.json");
    if config.extension().is_some_and(|ext| ext == "json") {
        // Require the canonical document in the locked profile directory,
        // including when it does not exist yet.
        let parent = config
            .parent()
            .filter(|value| !value.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if config.file_name().and_then(|name| name.to_str()) != Some("device.json")
            || fs::canonicalize(parent).map_err(|_| Error::Io)? != directory
        {
            return Err(Error::InvalidArgument);
        }
        if exists(&path)? {
            checked_path(config, false, true)?;
            let document = IdentityDocument::read(open_private(&path)?)?;
            return from_document(directory, path, document, lock, false, override_root);
        }
        return migrate_legacy(
            directory,
            legacy_config.ok_or(Error::Unauthenticated)?,
            lock,
            None,
            override_root,
        );
    }
    if legacy_config.is_some() || exists(&path)? {
        return Err(Error::InvalidArgument);
    }
    legacy_service(directory, config, lock, override_root)
}

fn first_run_server(server: Option<String>) -> Result<String, Error> {
    if let Some(server) = server {
        return Ok(server);
    }
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        return Err(Error::Unauthenticated);
    }
    eprint!("RDC server HTTPS origin: ");
    std::io::stderr().flush().map_err(|_| Error::Io)?;
    read_server_origin(stdin.lock())
}

fn read_server_origin(input: impl BufRead) -> Result<String, Error> {
    let mut origin = String::new();
    input
        .take(2049)
        .read_line(&mut origin)
        .map_err(|_| Error::Io)?;
    if origin.len() > 2048 {
        return Err(Error::InvalidArgument);
    }
    rdc_client_adapters::transport::normalize_server(origin.trim())
}

pub(super) fn load_or_prepare(
    portable: bool,
    data_dir: Option<&str>,
    config: Option<&str>,
    legacy_config: Option<&str>,
    server: Option<&str>,
    file_root: Option<&str>,
) -> Result<Profile, Error> {
    if (config.is_some() && server.is_some()) || (legacy_config.is_some() && config.is_none()) {
        return Err(Error::InvalidArgument);
    }
    let server = server
        .map(rdc_client_adapters::transport::normalize_server)
        .transpose()?;
    let directory = selected_directory(portable, data_dir)?;
    let override_root = file_root.map(Path::new);
    if let Some(root) = override_root {
        directory_root(root)?;
    }
    // Ask for a server before creating any state in an unconfigured profile.
    let initial_server = if !exists(&directory)? && config.is_none() {
        let origin = first_run_server(server.clone())?;
        let parent = directory.parent().ok_or(Error::InvalidArgument)?;
        if !parent.as_os_str().is_empty() {
            create_directory(parent, true)?;
        }
        create_directory(&directory, false)?;
        Some(origin)
    } else {
        None
    };
    checked_path(&directory, true, true)?;
    let directory = fs::canonicalize(directory).map_err(|_| Error::Io)?;
    let lock = lock_profile(&directory)?;
    let path = directory.join("device.json");
    if let Some(config) = config {
        return load_explicit_config(
            directory,
            lock,
            Path::new(config),
            legacy_config.map(Path::new),
            override_root,
        );
    }
    if exists(&path)? {
        let document = IdentityDocument::read(open_private(&path)?)?;
        verify_server(server.as_deref(), document.server())?;
        return from_document(directory, path, document, lock, false, override_root);
    }
    let legacy = directory.join("device.env");
    if exists(&legacy)? {
        return migrate_legacy(directory, &legacy, lock, server.as_deref(), override_root);
    }
    if !empty_profile(&directory, override_root)? {
        return Err(Error::Unauthenticated);
    }
    let origin = initial_server.map_or_else(|| first_run_server(server), Ok)?;
    prepare_new(directory, lock, origin, override_root)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LocalAction {
    Status,
    Logout,
    Resume,
}

fn management_directory(
    portable: bool,
    data_dir: Option<&str>,
    config: Option<&str>,
) -> Result<PathBuf, Error> {
    let directory = selected_directory(portable, data_dir)?;
    if let Some(config) = config {
        let config = Path::new(config);
        if config.file_name().and_then(|name| name.to_str()) != Some("device.json") {
            return Err(Error::InvalidArgument);
        }
        let parent = config
            .parent()
            .filter(|value| !value.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if fs::canonicalize(parent).map_err(|_| Error::Io)?
            != fs::canonicalize(&directory).map_err(|_| Error::Io)?
        {
            return Err(Error::InvalidArgument);
        }
    }
    Ok(directory)
}

fn report_status(directory: &Path) -> Result<(), Error> {
    println!("profile={}", directory.display());
    if !exists(directory)? {
        println!("connection_intent=unconfigured");
        return Ok(());
    }
    checked_path(directory, true, true)?;
    let path = directory.join("device.json");
    if !exists(&path)? {
        println!("connection_intent=unconfigured");
        println!("No native device.json. Prepare or migrate the profile with --init.");
        return Ok(());
    }
    let document = IdentityDocument::read(open_private(&path)?)?;
    let lock_state = if exists(&directory.join("runtime.lock"))? {
        match open_profile_lock(directory, false) {
            Ok(lock) => {
                drop(lock);
                "free"
            }
            Err(Error::ResourceExhausted) => "held",
            Err(error) => return Err(error),
        }
    } else {
        "absent"
    };
    println!("server={}", document.server());
    println!("device_uuid={}", document.device_uuid());
    println!("identity=valid");
    println!(
        "connection_intent={}",
        if document.connection_paused() {
            "paused"
        } else {
            "enabled"
        }
    );
    println!("runtime_lock={lock_state}");
    println!("server_presence=not_checked");
    Ok(())
}

pub(super) fn manage(
    action: LocalAction,
    portable: bool,
    data_dir: Option<&str>,
    config: Option<&str>,
) -> Result<(), Error> {
    let directory = management_directory(portable, data_dir, config)?;
    if action == LocalAction::Status {
        return report_status(&directory);
    }
    checked_path(&directory, true, true)?;
    let directory = fs::canonicalize(directory).map_err(|_| Error::Io)?;
    let path = directory.join("device.json");
    if !exists(&path)? {
        eprintln!("No native device.json. Prepare or migrate the profile with --init first.");
        return Err(Error::Unauthenticated);
    }
    let _lock = lock_profile(&directory).inspect_err(|error| {
        if *error == Error::ResourceExhausted {
            eprintln!("Stop the running client or service before changing its connection intent.");
        }
    })?;
    let mut document = IdentityDocument::read(open_private(&path)?)?;
    let paused = action == LocalAction::Logout;
    document.set_connection_paused(&path, paused)?;
    if paused {
        println!("connection_intent=paused");
        println!(
            "Local connection disabled. Identity and files retained; server grants unchanged."
        );
    } else {
        println!("connection_intent=enabled");
        println!("Connection enabled. Start the client or service explicitly.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interactive_server_origin_accepts_https_and_rejects_bad_input() {
        assert_eq!(
            read_server_origin(std::io::Cursor::new(b"https://fixture.invalid\r\n")),
            Ok("wss://fixture.invalid/device/v1/connect".into())
        );
        for malformed in [
            "",
            "http://fixture.invalid",
            "https://user@fixture.invalid",
            "https://fixture.invalid?other=value",
            "https://fixture.invalid/#fragment",
            "https://fixture.invalid/other",
        ] {
            assert!(read_server_origin(std::io::Cursor::new(malformed)).is_err());
        }
        assert!(read_server_origin(std::io::Cursor::new("x".repeat(2049))).is_err());
    }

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

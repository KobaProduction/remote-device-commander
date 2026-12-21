//! The client exposes a real isolated local acceptance path.
use std::process::Command;
#[test]
fn isolated_self_check_runs_a_real_terminal_and_binary_transfer()
-> Result<(), Box<dyn std::error::Error>> {
    let output = Command::new(std::env::var("CARGO_BIN_EXE_remote-device-commander")?)
        .arg("--self-check")
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("terminal=ok binary=ok http_proxy=off")
    );
    Ok(())
}
#[test]
fn absent_configuration_and_unknown_options_fail_closed() -> Result<(), Box<dyn std::error::Error>>
{
    for arguments in [
        Vec::<&str>::new(),
        vec!["--disable-tls-verification"],
        vec!["--enable-http-proxy"],
    ] {
        let output = Command::new(std::env::var("CARGO_BIN_EXE_remote-device-commander")?)
            .args(arguments)
            .output()?;
        assert!(!output.status.success());
    }
    Ok(())
}

struct LocalFixture(std::path::PathBuf);

impl LocalFixture {
    fn new() -> std::io::Result<Self> {
        use std::fmt::Write as _;
        let mut suffix = String::new();
        for byte in remote_device_commander_adapters::wire_terminal::new_message_uuid().value {
            let _ = write!(suffix, "{byte:02x}");
        }
        let directory = std::env::temp_dir().join(format!("rdc-cli-management-{suffix}"));
        std::fs::create_dir(&directory)?;
        Ok(Self(directory))
    }

    fn call(
        &self,
        binary: &std::path::Path,
        args: &[&str],
    ) -> std::io::Result<std::process::Output> {
        Command::new(binary)
            .current_dir(&self.0)
            .env("XDG_DATA_HOME", self.0.join("xdg"))
            .env("LOCALAPPDATA", self.0.join("localappdata"))
            .args(args)
            .output()
    }
}

impl Drop for LocalFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn assert_success(output: &std::process::Output, marker: &str) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains(marker));
}

#[test]
fn local_management_does_not_initialize_missing_profile() -> Result<(), Box<dyn std::error::Error>>
{
    let fixture = LocalFixture::new()?;
    let executable = std::env::var("CARGO_BIN_EXE_remote-device-commander")?;
    let binary = std::path::Path::new(&executable);
    let profile = fixture.0.join("missing");
    let path = profile.to_str().ok_or("invalid fixture path")?;
    assert_success(
        &fixture.call(binary, &["--status", "--data-dir", path])?,
        "connection_intent=unconfigured",
    );
    for flag in ["--logout", "--resume"] {
        assert!(
            !fixture
                .call(binary, &[flag, "--data-dir", path])?
                .status
                .success()
        );
    }
    assert!(!profile.exists());
    assert!(
        !fixture
            .call(binary, &["--logout", "--server", "https://fixture.invalid"])?
            .status
            .success()
    );
    assert!(
        !fixture
            .call(binary, &["--logout", "--resume"])?
            .status
            .success()
    );
    assert!(!fixture.0.join("xdg").exists());
    assert!(!fixture.0.join("localappdata").exists());
    Ok(())
}

#[test]
fn local_management_preserves_identity_and_refuses_a_held_runtime_lock()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = LocalFixture::new()?;
    let executable = std::env::var("CARGO_BIN_EXE_remote-device-commander")?;
    let binary = std::path::Path::new(&executable);
    let profile = fixture.0.join("profile");
    let path = profile.to_str().ok_or("invalid fixture path")?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let server = format!("https://{}", listener.local_addr()?);
    assert!(
        fixture
            .call(binary, &["--init", "--data-dir", path, "--server", &server])?
            .status
            .success()
    );
    let document = profile.join("device.json");
    let original = std::fs::read(&document)?;
    let user_file = fixture.0.join("keep.bin");
    std::fs::write(&user_file, b"user fixture")?;
    assert_success(
        &fixture.call(binary, &["--status", "--data-dir", path])?,
        "connection_intent=enabled",
    );
    assert_eq!(std::fs::read(&document)?, original);

    assert_lock_protected(&fixture, binary, &profile, &original)?;

    assert_paused_profile(&fixture, binary, &profile, &original, &listener)?;
    assert_success(
        &fixture.call(binary, &["--resume", "--data-dir", path])?,
        "connection_intent=enabled",
    );
    assert_eq!(std::fs::read(&document)?, original);
    assert_eq!(std::fs::read(&user_file)?, b"user fixture");
    assert_success(
        &fixture.call(binary, &["--resume", "--data-dir", path])?,
        "connection_intent=enabled",
    );
    assert_eq!(std::fs::read(&document)?, original);
    assert!(
        matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
    );
    Ok(())
}

fn assert_paused_profile(
    fixture: &LocalFixture,
    binary: &std::path::Path,
    profile: &std::path::Path,
    original: &[u8],
    listener: &std::net::TcpListener,
) -> Result<(), Box<dyn std::error::Error>> {
    let path = profile.to_str().ok_or("invalid fixture path")?;
    let document = profile.join("device.json");
    assert_success(
        &fixture.call(binary, &["--logout", "--data-dir", path])?,
        "connection_intent=paused",
    );
    let paused = std::fs::read(&document)?;
    assert_ne!(paused, original);
    assert_success(
        &fixture.call(binary, &["--logout", "--data-dir", path])?,
        "connection_intent=paused",
    );
    assert_eq!(std::fs::read(&document)?, paused);
    assert_success(
        &fixture.call(binary, &["--status", "--data-dir", path])?,
        "connection_intent=paused",
    );
    assert!(
        !fixture
            .call(binary, &["--once", "--data-dir", path])?
            .status
            .success()
    );
    assert!(
        !fixture
            .call(binary, &["--pair", "--data-dir", path])?
            .status
            .success()
    );
    assert!(
        fixture
            .call(binary, &["--init", "--data-dir", path])?
            .status
            .success()
    );
    assert_eq!(std::fs::read(&document)?, paused);
    assert!(
        matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
    );
    Ok(())
}

fn assert_lock_protected(
    fixture: &LocalFixture,
    binary: &std::path::Path,
    profile: &std::path::Path,
    original: &[u8],
) -> Result<(), Box<dyn std::error::Error>> {
    let path = profile.to_str().ok_or("invalid fixture path")?;
    let document = profile.join("device.json");
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(profile.join("runtime.lock"))?;
    lock.try_lock().map_err(|error| format!("{error:?}"))?;
    assert_success(
        &fixture.call(binary, &["--status", "--data-dir", path])?,
        "runtime_lock=held",
    );
    for flag in ["--logout", "--resume"] {
        let denied = fixture.call(binary, &[flag, "--data-dir", path])?;
        assert!(!denied.status.success());
        assert!(String::from_utf8_lossy(&denied.stderr).contains("ResourceExhausted"));
    }
    assert_eq!(std::fs::read(document)?, original);
    lock.unlock()?;
    drop(lock);
    Ok(())
}

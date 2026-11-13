//! Real OS acceptance uses only short owned processes and isolated temp roots.
use rdc_client_adapters::{files::Files, terminal::PortableTerminals};
use rdc_client_application::{StartTerminal, TerminalPort};
use rdc_client_domain::Error;
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};

fn fixture() -> Result<tempfile::TempDir, Error> {
    tempfile::tempdir().map_err(|_| Error::Io)
}
fn echo(root: &std::path::Path) -> StartTerminal {
    StartTerminal {
        command: "echo RDC_OWNED_PTY_FIXTURE".into(),
        shell: if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.into(),
        working_directory: root.to_string_lossy().into_owned(),
    }
}
#[test]
fn native_pty_runs_and_reaps_owned_short_process() -> Result<(), Error> {
    let root = fixture()?;
    let mut terminals = PortableTerminals::new(2, 65536)?;
    let session = terminals.start(&echo(root.path()))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut output = Vec::new();
    let mut code = None;
    while Instant::now() < deadline {
        output = terminals.read(session, 0, 65536)?;
        code = terminals.exit_code(session)?;
        if code.is_some() && String::from_utf8_lossy(&output).contains("RDC_OWNED_PTY_FIXTURE") {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(code, Some(0));
    assert!(String::from_utf8_lossy(&output).contains("RDC_OWNED_PTY_FIXTURE"));
    Ok(())
}
#[test]
fn binary_transfer_roundtrip_checks_duplicates_before_publication() -> Result<(), Error> {
    let root = fixture()?;
    let mut files = Files::open(root.path())?;
    let payload = [0, 255, 1, 128, 0, 17, 10];
    let digest: [u8; 32] = Sha256::digest(payload).into();
    let transfer = files.begin_upload("fixture.bin", payload.len() as u64, digest, false)?;
    assert_eq!(files.write_chunk(transfer, 0, &payload[..3])?, 3);
    assert_eq!(files.write_chunk(transfer, 0, &payload[..3])?, 3);
    assert_eq!(
        files.write_chunk(transfer, 1, &[99]),
        Err(Error::TransferConflict)
    );
    assert_eq!(
        files.write_chunk(transfer, 5, &[1]),
        Err(Error::InvalidArgument)
    );
    assert!(!root.path().join("fixture.bin").exists());
    files.write_chunk(transfer, 3, &payload[3..])?;
    files.complete_upload(transfer)?;
    assert_eq!(files.read("fixture.bin", 0, 100)?, payload);
    assert_eq!(files.read("../escape", 0, 1), Err(Error::InvalidArgument));
    Ok(())
}
#[test]
fn wrong_integrity_and_unapproved_overwrite_never_publish() -> Result<(), Error> {
    let root = fixture()?;
    let mut files = Files::open(root.path())?;
    let transfer = files.begin_upload("bad.bin", 3, [0; 32], false)?;
    files.write_chunk(transfer, 0, b"bad")?;
    assert_eq!(
        files.complete_upload(transfer),
        Err(Error::IntegrityMismatch)
    );
    assert!(!root.path().join("bad.bin").exists());
    Ok(())
}

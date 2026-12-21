//! An explicit local diagnostic using only owned fixtures; no remote authority.
use crate::{files::Files, terminal::PortableTerminals};
use remote_device_commander_application::{StartTerminal, TerminalPort};
use remote_device_commander_domain::Error;
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};

/// Exercise an owned native console and SHA256-verified binary publication.
///
/// # Errors
/// Returns a typed failure on OS errors, timeout, incorrect exit or byte mismatch.
pub fn run() -> Result<(), Error> {
    let directory = tempfile::Builder::new()
        .prefix("rdc-owned-self-check-")
        .tempdir()
        .map_err(|_| Error::Io)?;
    let mut terminals = PortableTerminals::new(1, 65536)?;
    let request = StartTerminal {
        command: "echo RDC_OWNED_SELF_CHECK".into(),
        shell: if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.into(),
        working_directory: directory.path().to_string_lossy().into_owned(),
    };
    let session = terminals.start(&request)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let output = terminals.read(session, 0, 65536)?;
        if terminals.exit_code(session)? == Some(0)
            && String::from_utf8_lossy(&output).contains("RDC_OWNED_SELF_CHECK")
        {
            break;
        }
        if Instant::now() >= deadline {
            return Err(Error::Io);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let payload = [0, 255, 128, 17, 0, 10];
    let mut files = Files::open(directory.path())?;
    let transfer = files.begin_upload(
        "roundtrip.bin",
        payload.len() as u64,
        Sha256::digest(payload).into(),
        false,
    )?;
    files.write_chunk(transfer, 0, &payload)?;
    files.complete_upload(transfer)?;
    if files.read("roundtrip.bin", 0, 256)? != payload {
        return Err(Error::IntegrityMismatch);
    }
    Ok(())
}

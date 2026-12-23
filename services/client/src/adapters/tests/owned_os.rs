//! Real OS acceptance uses only short owned processes and isolated temp roots.
use remote_device_commander_adapters::{files::Files, terminal::PortableTerminals};
use remote_device_commander_application::{StartTerminal, TerminalPort};
use remote_device_commander_domain::Error;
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
fn terminal_capacity_accepts_one_to_ten_slots() {
    assert!(PortableTerminals::new(1, 65536).is_ok());
    assert!(PortableTerminals::new(4, 65536).is_ok());
    assert!(PortableTerminals::new(10, 65536).is_ok());
    assert!(matches!(
        PortableTerminals::new(0, 65536),
        Err(Error::InvalidArgument)
    ));
    assert!(matches!(
        PortableTerminals::new(11, 65536),
        Err(Error::InvalidArgument)
    ));
}

#[test]
fn transfer_root_can_be_the_launch_directory_without_exposing_nested_identity() -> Result<(), Error>
{
    let root = fixture()?;
    let profile = root.path().join("remote-device-commander-data");
    std::fs::create_dir(&profile).map_err(|_| Error::Io)?;
    std::fs::write(profile.join("device.json"), b"synthetic-private").map_err(|_| Error::Io)?;
    std::fs::write(root.path().join("user.txt"), b"user-data").map_err(|_| Error::Io)?;
    let mut files = Files::open_with_profile(root.path(), Some(&profile))?;
    assert_eq!(files.read("user.txt", 0, 100)?, b"user-data");
    assert_eq!(
        files.read("remote-device-commander-data/device.json", 0, 100),
        Err(Error::InvalidArgument)
    );
    assert!(matches!(
        files.begin_download("remote-device-commander-data/device.json"),
        Err(Error::InvalidArgument)
    ));
    assert!(matches!(
        files.begin_upload("remote-device-commander-data/device.json", 0, [0; 32], true),
        Err(Error::InvalidArgument)
    ));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("remote-device-commander-data", root.path().join("alias"))
            .map_err(|_| Error::Io)?;
        assert!(files.begin_download("alias/device.json").is_err());
        assert!(
            files
                .begin_upload("alias/device.json", 0, [0; 32], true)
                .is_err()
        );
    }
    assert!(Files::open_with_profile(&profile, Some(&profile)).is_err());
    Ok(())
}

#[test]
fn legacy_user_files_remain_accessible_under_a_broader_transfer_root() -> Result<(), Error> {
    let root = fixture()?;
    let profile = root.path().join("remote-device-commander-data");
    let work = profile.join("files");
    std::fs::create_dir_all(&work).map_err(|_| Error::Io)?;
    std::fs::write(profile.join("device.json"), b"synthetic-private").map_err(|_| Error::Io)?;
    std::fs::write(profile.join("runtime.lock"), b"").map_err(|_| Error::Io)?;
    std::fs::write(work.join("keep.txt"), b"legacy-user-data").map_err(|_| Error::Io)?;
    let mut files = Files::open_with_profile(root.path(), Some(&profile))?;
    assert_eq!(
        files.read("remote-device-commander-data/files/keep.txt", 0, 100)?,
        b"legacy-user-data"
    );
    let payload = b"new-user-data";
    let transfer = files.begin_upload(
        "remote-device-commander-data/files/new.txt",
        payload.len() as u64,
        Sha256::digest(payload).into(),
        false,
    )?;
    files.write_chunk(transfer, 0, payload)?;
    files.complete_upload(transfer)?;
    assert_eq!(
        files.read("remote-device-commander-data/files/new.txt", 0, 100)?,
        payload
    );
    assert_eq!(
        files.read("remote-device-commander-data/device.json", 0, 100),
        Err(Error::InvalidArgument)
    );
    assert!(
        files
            .begin_upload(
                "remote-device-commander-data/runtime.lock",
                0,
                [0; 32],
                true
            )
            .is_err()
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("../device.json", work.join("identity-alias"))
            .map_err(|_| Error::Io)?;
        assert!(
            files
                .begin_download("remote-device-commander-data/files/identity-alias")
                .is_err()
        );
        std::os::unix::fs::symlink("..", work.join("private-alias")).map_err(|_| Error::Io)?;
        assert!(
            files
                .begin_upload(
                    "remote-device-commander-data/files/private-alias/device.json",
                    0,
                    [0; 32],
                    true
                )
                .is_err()
        );
    }
    Ok(())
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
fn completed_processes_release_active_slots_but_preserve_recent_output() -> Result<(), Error> {
    let root = fixture()?;
    let mut terminals = PortableTerminals::new(1, 65536)?;
    let first = terminals.start(&echo(root.path()))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while terminals.exit_code(first)?.is_none() {
        assert!(Instant::now() < deadline, "fixture did not exit");
        std::thread::sleep(Duration::from_millis(20));
    }
    let second = terminals.start(&echo(root.path()))?;
    assert_ne!(first, second);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if String::from_utf8_lossy(&terminals.read(first, 0, 65536)?)
            .contains("RDC_OWNED_PTY_FIXTURE")
        {
            break;
        }
        assert!(Instant::now() < deadline, "completed output was lost");
        std::thread::sleep(Duration::from_millis(20));
    }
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

#[test]
fn upload_and_download_share_one_bounded_transfer_budget() -> Result<(), Error> {
    let root = fixture()?;
    std::fs::write(root.path().join("source.bin"), b"fixture").map_err(|_| Error::Io)?;
    let mut files = Files::open(root.path())?;
    let digest: [u8; 32] = Sha256::digest(b"fixture").into();
    let mut downloads = Vec::new();
    for _ in 0..4 {
        downloads.push(files.begin_download("source.bin")?.0);
    }
    assert_eq!(
        files.begin_upload("destination.bin", 7, digest, false),
        Err(Error::ResourceExhausted)
    );
    files.cancel(downloads[0])?;
    let upload = files.begin_upload("destination.bin", 7, digest, false)?;
    assert!(matches!(
        files.begin_download("source.bin"),
        Err(Error::ResourceExhausted)
    ));
    files.cancel(upload)?;
    assert!(files.begin_download("source.bin").is_ok());
    Ok(())
}

#[test]
fn concurrent_destination_creator_cannot_be_overwritten() -> Result<(), Error> {
    let root = fixture()?;
    let mut files = Files::open(root.path())?;
    let digest: [u8; 32] = Sha256::digest(b"new").into();
    let transfer = files.begin_upload("existing.bin", 3, digest, false)?;
    files.write_chunk(transfer, 0, b"new")?;
    std::fs::write(root.path().join("existing.bin"), b"original").map_err(|_| Error::Io)?;
    assert_eq!(
        files.complete_upload(transfer),
        Err(Error::TransferConflict)
    );
    assert_eq!(
        std::fs::read(root.path().join("existing.bin")).map_err(|_| Error::Io)?,
        b"original"
    );
    assert_eq!(
        std::fs::read_dir(root.path())
            .map_err(|_| Error::Io)?
            .count(),
        1
    );
    Ok(())
}

#[test]
fn bounded_download_reads_pinned_binary_file_without_reopening_path() -> Result<(), Error> {
    let root = fixture()?;
    let payload = [0_u8, 255, 13, 0, 128, 127, 4];
    std::fs::write(root.path().join("source.bin"), payload).map_err(|_| Error::Io)?;
    let mut files = Files::open(root.path())?;
    let (transfer, size, sha) = files.begin_download("source.bin")?;
    assert_eq!(size, payload.len() as u64);
    assert_eq!(sha, <[u8; 32]>::from(Sha256::digest(payload)));
    let (first, eof) = files.read_download_chunk(transfer, 0, 3)?;
    assert_eq!(first, payload[..3]);
    assert!(!eof);
    let (second, eof) = files.read_download_chunk(transfer, 3, 16)?;
    assert_eq!(second, payload[3..]);
    assert!(eof);
    assert_eq!(
        files.read_download_chunk(transfer, size + 1, 1),
        Err(Error::InvalidArgument)
    );
    assert_eq!(
        files.read_download_chunk(transfer, 0, 0),
        Err(Error::InvalidArgument)
    );
    files.complete_download(transfer)?;
    assert_eq!(
        files.read_download_chunk(transfer, 0, 1),
        Err(Error::SessionNotFound)
    );
    Ok(())
}

#[test]
fn download_rejects_root_escape_and_cancellation_discards_handle() -> Result<(), Error> {
    let root = fixture()?;
    std::fs::write(root.path().join("small.bin"), b"file").map_err(|_| Error::Io)?;
    let mut files = Files::open(root.path())?;
    assert!(matches!(
        files.begin_download("../escape.bin"),
        Err(Error::InvalidArgument)
    ));
    let (transfer, _, _) = files.begin_download("small.bin")?;
    files.cancel(transfer)?;
    assert_eq!(
        files.read_download_chunk(transfer, 0, 2),
        Err(Error::SessionNotFound)
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn changed_source_fails_without_successful_download_completion() -> Result<(), Error> {
    let root = fixture()?;
    let target = root.path().join("changing.bin");
    std::fs::write(&target, b"source").map_err(|_| Error::Io)?;
    let mut files = Files::open(root.path())?;
    let (transfer, _, _) = files.begin_download("changing.bin")?;
    std::fs::write(&target, b"changed content").map_err(|_| Error::Io)?;
    assert_eq!(
        files.read_download_chunk(transfer, 0, 64),
        Err(Error::IntegrityMismatch)
    );
    assert_eq!(
        files.complete_download(transfer),
        Err(Error::IntegrityMismatch)
    );
    Ok(())
}

#[test]
fn begin_download_wire_command_returns_a_real_owned_transfer_handle() -> Result<(), Error> {
    use remote_device_commander_adapters::{wire, wire_files};
    let root = fixture()?;
    let payload = [0_u8, 255, 128, 10, 0, 3];
    std::fs::write(root.path().join("wire.bin"), payload).map_err(|_| Error::Io)?;
    let mut files = Files::open(root.path())?;
    let input = wire::Envelope {
        version: Some(wire::ProtocolVersion { major: 1, minor: 0 }),
        message_uuid: Some(wire::Uuid {
            value: vec![10; 16],
        }),
        operation_uuid: Some(wire::Uuid {
            value: vec![11; 16],
        }),
        fence: Some(wire::RouteFence {
            device_uuid: Some(wire::Uuid { value: vec![1; 16] }),
            boot_uuid: Some(wire::Uuid { value: vec![2; 16] }),
            connection_uuid: Some(wire::Uuid { value: vec![3; 16] }),
            server_epoch_uuid: Some(wire::Uuid { value: vec![4; 16] }),
            generation: 1,
        }),
        payload: Some(wire::envelope::Payload::Command(Box::new(wire::Command {
            action: Some(wire::command::Action::BeginDownload(Box::new(
                wire::BeginDownload {
                    path: "wire.bin".into(),
                },
            ))),
        }))),
        ..Default::default()
    };
    let output = wire_files::dispatch(&mut files, input)?;
    let Some(wire::envelope::Payload::CommandResult(response)) = output.payload else {
        return Err(Error::Internal);
    };
    assert_eq!(response.state, i32::from(wire::OperationState::Completed));
    let Some(wire::command_result::Result::Transfer(status)) = response.result else {
        return Err(Error::Internal);
    };
    assert_eq!(status.declared_size, payload.len() as u64);
    assert_eq!(status.sha256, Sha256::digest(payload).to_vec());
    assert_eq!(
        status.direction,
        i32::from(wire::TransferDirection::Download)
    );
    Ok(())
}

#[test]
fn begin_upload_and_complete_upload_are_separate_control_commands() -> Result<(), Error> {
    use remote_device_commander_adapters::{wire, wire_files};
    let root = fixture()?;
    let mut files = Files::open(root.path())?;
    let payload = [0_u8, 255, 42, 17, 0, 200, 11];
    let digest = Sha256::digest(payload).to_vec();
    let command = |action: wire::command::Action| wire::Envelope {
        version: Some(wire::ProtocolVersion { major: 1, minor: 0 }),
        message_uuid: Some(wire::Uuid {
            value: vec![10; 16],
        }),
        operation_uuid: Some(wire::Uuid {
            value: vec![11; 16],
        }),
        fence: Some(wire::RouteFence {
            device_uuid: Some(wire::Uuid { value: vec![1; 16] }),
            boot_uuid: Some(wire::Uuid { value: vec![2; 16] }),
            connection_uuid: Some(wire::Uuid { value: vec![3; 16] }),
            server_epoch_uuid: Some(wire::Uuid { value: vec![4; 16] }),
            generation: 1,
        }),
        payload: Some(wire::envelope::Payload::Command(Box::new(wire::Command {
            action: Some(action),
        }))),
        ..Default::default()
    };
    let result = wire_files::dispatch(
        &mut files,
        command(wire::command::Action::BeginUpload(Box::new(
            wire::BeginUpload {
                path: "upload-wire.bin".into(),
                declared_size: payload.len() as u64,
                sha256: digest.clone(),
                overwrite: false,
            },
        ))),
    )?;
    let Some(wire::envelope::Payload::CommandResult(outcome)) = result.payload else {
        return Err(Error::Internal);
    };
    let Some(wire::command_result::Result::Transfer(status)) = outcome.result else {
        return Err(Error::Internal);
    };
    assert_eq!(status.direction, wire::TransferDirection::Upload as i32);
    assert_eq!(status.sha256, digest);
    assert!(!root.path().join("upload-wire.bin").exists());
    let transfer_uuid: [u8; 16] = status
        .transfer_uuid
        .ok_or(Error::Internal)?
        .value
        .try_into()
        .map_err(|_| Error::InvalidArgument)?;
    let transfer = remote_device_commander_domain::TransferUuid::new(transfer_uuid)?;
    files.write_chunk(transfer, 0, &payload[..3])?;
    files.write_chunk(transfer, 3, &payload[3..])?;
    let response = wire_files::dispatch(
        &mut files,
        command(wire::command::Action::CompleteUpload(Box::new(
            wire::CompleteUpload {
                transfer_uuid: Some(wire::Uuid {
                    value: transfer_uuid.to_vec(),
                }),
            },
        ))),
    )?;
    assert!(matches!(
        response.payload,
        Some(wire::envelope::Payload::CommandResult(reply))
            if reply.state == wire::OperationState::Completed as i32
    ));
    assert_eq!(
        std::fs::read(root.path().join("upload-wire.bin")).map_err(|_| Error::Io)?,
        payload
    );
    Ok(())
}

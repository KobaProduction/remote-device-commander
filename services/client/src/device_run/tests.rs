//! Runtime regression fixtures use only owned test processes.
use super::*;
use remote_device_commander_application::{
    StartTerminal,
    terminal::{TerminalSnapshot, TerminalState},
};
use remote_device_commander_domain::{ConnectionUuid, OperationUuid, ServerEpochUuid};

#[cfg(all(target_os = "linux", feature = "wss"))]
#[test]
fn register_selects_only_the_installed_profile() -> Result<(), Error> {
    let defaults = registration_arguments(&[])?;
    let args = LaunchArguments::parse(&defaults)?;
    assert_eq!(
        args.get("--data-dir"),
        Some("/var/lib/remote-device-commander")
    );
    assert_eq!(
        args.get("--file-root"),
        Some("/var/lib/remote-device-commander/files")
    );
    assert_eq!(
        args.get("--server"),
        Some("https://remote-device-commander.koba.nexus")
    );
    assert!(args.get("--config").is_none());
    let custom = registration_arguments(&["--server".into(), "https://rdc.example".into()])?;
    assert_eq!(
        LaunchArguments::parse(&custom)?.get("--server"),
        Some("https://rdc.example")
    );
    for flags in [
        vec!["--server".into()],
        vec!["--data-dir".into(), "/tmp".into()],
        vec!["--temporary".into()],
    ] {
        assert!(registration_arguments(&flags).is_err());
    }
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn msi_uninstall_archives_only_after_acknowledgement() -> Result<(), Error> {
    use std::fs;
    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let nonce = wire_terminal::new_message_uuid().value;
    let path = std::env::temp_dir().join(format!("rdc msi {nonce:x?}"));
    let dir = path.to_str().ok_or(Error::Io)?;
    uninstall_msi(dir, async |_| Err(Error::Internal)).await?;
    assert!(!path.exists());
    fs::create_dir(&path).map_err(|_| Error::Io)?;
    let _fixture = Fixture(path.clone());
    let prepare =
        || profile::load_or_prepare(false, Some(dir), None, Some("https://localhost"), None);
    let original = prepare()?;
    let id = original.device_uuid.clone();
    let document = path.join("device.json");
    let bytes = fs::read(&document).map_err(|_| Error::Io)?;
    assert_eq!(
        uninstall_msi(dir, async |_| Err(Error::Internal)).await,
        Err(Error::ResourceExhausted)
    );
    drop(original);
    assert_eq!(
        uninstall_msi(dir, async |_| Err(Error::DeviceUnavailable)).await,
        Err(Error::DeviceUnavailable)
    );
    assert!(fs::read(&document).map_err(|_| Error::Io)? == bytes);
    uninstall_msi(dir, async |settings| {
        assert_eq!(settings.device_uuid, id);
        Ok(())
    })
    .await?;
    assert!(!document.exists());
    let archive = path.join(format!("device.revoked.{id}"));
    assert!(fs::read(archive).map_err(|_| Error::Io)? == bytes);
    uninstall_msi(dir, async |_| Err(Error::Internal)).await?;
    assert_ne!(prepare()?.device_uuid, id);
    Ok(())
}

#[cfg(unix)]
fn parse_settings(arguments: &[String]) -> Result<Settings, Error> {
    let args = LaunchArguments::parse(arguments)?;
    Settings::from_arguments(&args)
}

#[cfg(unix)]
#[test]
fn service_rejects_split_configuration() {
    let args = ["--config".to_owned(), "device.env".to_owned()];
    assert!(matches!(parse_settings(&args), Err(Error::InvalidArgument)));
}

#[cfg(unix)]
#[test]
fn first_run_creates_native_identity_once_and_preserves_existing_profile() -> Result<(), Error> {
    use std::fs;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let suffix =
        wire_terminal::new_message_uuid()
            .value
            .iter()
            .fold(String::new(), |mut text, byte| {
                use std::fmt::Write as _;
                let _ = write!(text, "{byte:02x}");
                text
            });
    let parent = std::env::temp_dir().join(format!("rdc-native-init-{suffix}"));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&parent)
        .map_err(|_| Error::Io)?;
    let fixture = Fixture(parent);
    let directory = fixture.0.join("profile");
    let args = [
        "--data-dir".to_owned(),
        directory.to_string_lossy().into_owned(),
        "--server".to_owned(),
        "https://fixture.invalid".to_owned(),
        "--once".to_owned(),
    ];
    let settings = parse_settings(&args)?;
    assert_eq!(settings.server, "wss://fixture.invalid/device/v1/connect");
    let device = settings.device;
    let document = directory.join("device.json");
    let key = fs::read(&document).map_err(|_| Error::Io)?;
    assert!(key.starts_with(b"{"));
    assert_eq!(
        settings.root,
        std::env::current_dir().map_err(|_| Error::Io)?
    );
    assert_eq!(
        fs::metadata(&document).map_err(|_| Error::Io)?.mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(&directory).map_err(|_| Error::Io)?.mode() & 0o777,
        0o700
    );
    for unused in ["device.env", "device.key", "device.csr", "files"] {
        assert!(!directory.join(unused).exists());
    }
    drop(settings);
    let resumed = parse_settings(&args[..2])?;
    assert_eq!(resumed.device, device);
    assert!(fs::read(&document).map_err(|_| Error::Io)? == key);
    drop(resumed);
    let mut conflicting = args.to_vec();
    conflicting[3] = "https://other.invalid".into();
    assert!(matches!(
        parse_settings(&conflicting),
        Err(Error::InvalidArgument)
    ));
    assert!(fs::read(&document).map_err(|_| Error::Io)? == key);
    Ok(())
}

fn route() -> Result<RouteFence, Error> {
    Ok(RouteFence {
        device_uuid: DeviceUuid::new([1; 16])?,
        boot_uuid: BootUuid::new([2; 16])?,
        connection_uuid: ConnectionUuid::new([3; 16])?,
        server_epoch_uuid: ServerEpochUuid::new([4; 16])?,
        generation: 1,
    })
}
fn wire_route(route: RouteFence) -> wire::RouteFence {
    let id = |bytes: [u8; 16]| {
        Some(wire::Uuid {
            value: bytes.to_vec(),
        })
    };
    wire::RouteFence {
        device_uuid: id(route.device_uuid.bytes()),
        boot_uuid: id(route.boot_uuid.bytes()),
        connection_uuid: id(route.connection_uuid.bytes()),
        server_epoch_uuid: id(route.server_epoch_uuid.bytes()),
        generation: route.generation,
    }
}
fn capabilities() -> wire::Capabilities {
    wire::Capabilities {
        terminal: true,
        files: false,
        http_proxy: false,
        search: false,
        process_admin: false,
        shutdown: false,
    }
}
fn terminal_request() -> StartTerminal {
    // Keep the terminal alive until the test releases its owned device.
    // An echo process can exit before the capacity assertion on fast hosts.
    StartTerminal {
        command: if cfg!(windows) {
            "set /p RDC_CAPACITY_INPUT="
        } else {
            "IFS= read -r rdc_capacity_input"
        }
        .into(),
        shell: if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.into(),
        working_directory: std::env::temp_dir().to_string_lossy().into_owned(),
    }
}
fn start(route: RouteFence) -> wire::Envelope {
    let request = terminal_request();
    wire::Envelope {
        version: Some(wire::ProtocolVersion { major: 1, minor: 0 }),
        message_uuid: Some(wire_terminal::new_message_uuid()),
        fence: Some(wire_route(route)),
        operation_uuid: Some(wire::Uuid { value: vec![8; 16] }),
        trace_context: None,
        payload: Some(wire::envelope::Payload::Command(Box::new(wire::Command {
            action: Some(wire::command::Action::StartTerminal(Box::new(
                wire::StartTerminal {
                    command: request.command,
                    shell: request.shell,
                    working_directory: request.working_directory,
                    initial_wait_ms: 0,
                    launch_sequence: 1,
                },
            ))),
        }))),
    }
}
fn device(route: RouteFence) -> Result<Arc<Mutex<Option<OwnedDevice>>>, Error> {
    Ok(Arc::new(Mutex::new(Some(Device::new(
        route,
        ProxyPolicy::default(),
        PortableTerminals::new(4, 65536)?,
        NoLoopback,
    )))))
}
fn completed(envelope: wire::Envelope) -> bool {
    matches!(envelope.payload, Some(wire::envelope::Payload::CommandResult(result)) if result.state == i32::from(wire::OperationState::Completed))
}

#[tokio::test]
async fn retransmitted_launch_reconciles_even_at_current_capacity() -> Result<(), Error> {
    let route = route()?;
    let device = device(route)?;
    let files = Arc::new(Mutex::new(Files::open(&std::env::temp_dir())?));
    let proxies = Arc::new(Mutex::new(ProxyRoutes::new(false)));
    let envelope = start(route);
    assert!(completed(
        command(
            ClientResources {
                device: Arc::clone(&device),
                files: Arc::clone(&files),
                proxies: Arc::clone(&proxies),
            },
            envelope.clone(),
            std::env::temp_dir(),
            route,
            &capabilities(),
            1
        )
        .await?
    ));
    assert!(completed(
        command(
            ClientResources {
                device: Arc::clone(&device),
                files: Arc::clone(&files),
                proxies: Arc::clone(&proxies),
            },
            envelope,
            std::env::temp_dir(),
            route,
            &capabilities(),
            1
        )
        .await?
    ));
    let sessions: Vec<TerminalSnapshot> = device
        .lock()
        .map_err(|_| Error::Internal)?
        .as_mut()
        .ok_or(Error::Internal)?
        .terminals(route)?;
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].state, TerminalState::Running);
    Ok(())
}

#[tokio::test]
async fn authenticated_reconnect_lowers_the_actual_terminal_port_limit() -> Result<(), Error> {
    let old = route()?;
    let device = device(old)?;
    device
        .lock()
        .map_err(|_| Error::Internal)?
        .as_mut()
        .ok_or(Error::Internal)?
        .start_terminal_once(old, OperationUuid::new([8; 16])?, 1, &terminal_request())?;
    let new = RouteFence {
        connection_uuid: ConnectionUuid::new([9; 16])?,
        generation: 2,
        ..old
    };
    let welcome = wire::ServerWelcome {
        capabilities: Some(capabilities()),
        limits: Some(wire::Limits {
            max_envelope_bytes: 1024 * 1024,
            max_chunk_bytes: 256 * 1024,
            max_terminals: 1,
            max_transfers: 0,
            max_proxy_streams: 0,
            retained_output_bytes: 65536,
        }),
    };
    install(Arc::clone(&device), new, &welcome).await?;
    let sessions = device
        .lock()
        .map_err(|_| Error::Internal)?
        .as_mut()
        .ok_or(Error::Internal)?
        .terminals(new)?;
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].state, TerminalState::Running);
    assert_eq!(
        device
            .lock()
            .map_err(|_| Error::Internal)?
            .as_mut()
            .ok_or(Error::Internal)?
            .start_terminal_once(new, OperationUuid::new([7; 16])?, 1, &terminal_request()),
        Err(Error::ResourceExhausted)
    );
    Ok(())
}

#[tokio::test]
async fn unrelated_data_demand_cannot_abort_active_auxiliary_channel() -> Result<(), Error> {
    let mut data = DataTask::new();
    data.channel = Some(vec![5; 16]);
    data.task = Some(tokio::spawn(std::future::pending::<()>()));

    assert_eq!(
        data.reserve_channel(vec![6; 16]),
        Err(Error::ResourceExhausted)
    );
    assert_eq!(data.channel.as_deref(), Some(vec![5; 16].as_slice()));
    assert!(!data.task.as_ref().ok_or(Error::Internal)?.is_finished());
    assert_eq!(data.reserve_channel(vec![5; 16]), Ok(false));

    let current = data.task.take().ok_or(Error::Internal)?;
    current.abort();
    let _ = current.await;
    assert_eq!(
        data.reserve_channel(vec![5; 16]),
        Err(Error::InvalidArgument)
    );
    assert_eq!(data.reserve_channel(vec![6; 16]), Ok(true));
    assert_eq!(data.channel.as_deref(), Some(vec![6; 16].as_slice()));
    Ok(())
}

#[test]
fn malformed_auxiliary_channel_uuid_is_rejected_before_reservation() {
    let mut data = DataTask::new();
    assert_eq!(
        data.reserve_channel(vec![1; 8]),
        Err(Error::InvalidArgument)
    );
    assert_eq!(
        data.reserve_channel(vec![0; 16]),
        Err(Error::InvalidArgument)
    );
    assert!(data.channel.is_none());
}

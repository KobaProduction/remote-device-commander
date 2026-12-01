//! Runtime regression fixtures use only owned short echo processes.
use super::*;
use rdc_client_application::{StartTerminal, terminal::TerminalSnapshot};
use rdc_client_domain::{ConnectionUuid, OperationUuid, ServerEpochUuid};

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
    StartTerminal {
        command: "echo RDC_CAPACITY_OWNED_FIXTURE".into(),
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

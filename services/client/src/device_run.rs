//! Runtime composition of credentials, bounded outbound connection and native use cases.
use rdc_client_adapters::{
    route_from_wire,
    terminal::PortableTerminals,
    transport::{self, Connection, TlsCredentials, TransportKind},
    wire,
    wire_terminal::{self, NoLoopback, OwnedDevice},
};
use rdc_client_application::Device;
use rdc_client_application::reconnect::ReconnectPolicy;
use rdc_client_domain::{BootUuid, DeviceUuid, Error, ProxyPolicy, RouteFence};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Settings {
    server: String,
    transport: TransportKind,
    device: DeviceUuid,
    ca: PathBuf,
    certificate: PathBuf,
    key: PathBuf,
    root: PathBuf,
    once: bool,
}
impl Settings {
    fn parse(arguments: &[String]) -> Result<Self, Error> {
        let mut values = BTreeMap::new();
        let mut once = false;
        let mut index = 0;
        while index < arguments.len() {
            let key = arguments[index].as_str();
            if key == "--once" {
                once = true;
                index += 1;
                continue;
            }
            if key == "--enable-http-proxy" {
                return Err(Error::CapabilityDisabled);
            }
            if ![
                "--server",
                "--transport",
                "--device-uuid",
                "--ca-cert",
                "--client-cert",
                "--client-key",
                "--file-root",
            ]
            .contains(&key)
            {
                return Err(Error::InvalidArgument);
            }
            let value = arguments.get(index + 1).ok_or(Error::InvalidArgument)?;
            if values.insert(key, value.as_str()).is_some() {
                return Err(Error::InvalidArgument);
            }
            index += 2;
        }
        let get = |key| values.get(key).copied().ok_or(Error::InvalidArgument);
        let transport = match get("--transport")? {
            "grpc" => TransportKind::Grpc,
            "wss" => TransportKind::Wss,
            _ => return Err(Error::InvalidArgument),
        };
        let server = get("--server")?.to_owned();
        transport::validate_endpoint(transport, &server)?;
        let root =
            std::fs::canonicalize(get("--file-root")?).map_err(|_| Error::InvalidArgument)?;
        if !root.is_dir() {
            return Err(Error::InvalidArgument);
        }
        Ok(Self {
            server,
            transport,
            device: wire_terminal::parse_device_uuid(get("--device-uuid")?)?,
            ca: get("--ca-cert")?.into(),
            certificate: get("--client-cert")?.into(),
            key: get("--client-key")?.into(),
            root,
            once,
        })
    }
}

fn hello(device: DeviceUuid, boot: BootUuid) -> wire::Envelope {
    wire::Envelope {
        version: Some(wire::ProtocolVersion { major: 1, minor: 0 }),
        message_uuid: Some(wire_terminal::new_message_uuid()),
        fence: None,
        operation_uuid: None,
        trace_context: None,
        payload: Some(wire::envelope::Payload::ClientHello(Box::new(
            wire::ClientHello {
                device_uuid: Some(wire::Uuid {
                    value: device.bytes().to_vec(),
                }),
                boot_uuid: Some(wire::Uuid {
                    value: boot.bytes().to_vec(),
                }),
                client_version: env!("CARGO_PKG_VERSION").into(),
                capabilities: Some(wire::Capabilities {
                    terminal: true,
                    files: false,
                    http_proxy: false,
                    search: false,
                    process_admin: false,
                    shutdown: false,
                }),
                limits: Some(wire::Limits {
                    max_envelope_bytes: 1024 * 1024,
                    max_chunk_bytes: 256 * 1024,
                    max_terminals: 4,
                    max_transfers: 0,
                    max_proxy_streams: 0,
                    retained_output_bytes: 4 * 1024 * 1024,
                }),
            },
        ))),
    }
}

fn welcome(
    envelope: wire::Envelope,
    device: DeviceUuid,
    boot: BootUuid,
) -> Result<(wire::RouteFence, wire::ServerWelcome), Error> {
    let route = envelope.fence.ok_or(Error::Unauthenticated)?;
    let domain = route_from_wire(route.clone())?;
    if domain.device_uuid != device || domain.boot_uuid != boot {
        return Err(Error::Unauthenticated);
    }
    let Some(wire::envelope::Payload::ServerWelcome(welcome)) = envelope.payload else {
        return Err(Error::Unauthenticated);
    };
    let capabilities = welcome
        .capabilities
        .as_ref()
        .ok_or(Error::InvalidArgument)?;
    let limits = welcome.limits.as_ref().ok_or(Error::InvalidArgument)?;
    if capabilities.files
        || capabilities.http_proxy
        || capabilities.search
        || capabilities.process_admin
        || capabilities.shutdown
        || limits.max_envelope_bytes > 1024 * 1024
        || limits.max_chunk_bytes > 256 * 1024
        || limits.max_terminals > 4
        || limits.max_transfers > 0
        || limits.max_proxy_streams > 0
        || limits.retained_output_bytes > 4 * 1024 * 1024
    {
        return Err(Error::InvalidArgument);
    }
    Ok((route, welcome))
}

fn heartbeat(route: &wire::RouteFence, sequence: u64) -> wire::Envelope {
    wire::Envelope {
        version: Some(wire::ProtocolVersion { major: 1, minor: 0 }),
        message_uuid: Some(wire_terminal::new_message_uuid()),
        fence: Some(route.clone()),
        operation_uuid: None,
        trace_context: None,
        payload: Some(wire::envelope::Payload::Heartbeat(wire::Heartbeat {
            sequence,
        })),
    }
}

fn rejected(envelope: wire::Envelope, error: Error) -> wire::Envelope {
    wire::Envelope {
        version: Some(wire::ProtocolVersion { major: 1, minor: 0 }),
        message_uuid: Some(wire_terminal::new_message_uuid()),
        fence: envelope.fence,
        operation_uuid: envelope.operation_uuid,
        trace_context: envelope.trace_context,
        payload: Some(wire::envelope::Payload::CommandResult(Box::new(
            wire::CommandResult {
                state: wire::OperationState::Failed.into(),
                result: Some(wire::command_result::Result::Failure(
                    wire_terminal::failure(error),
                )),
            },
        ))),
    }
}

async fn install(
    device: Arc<Mutex<Option<OwnedDevice>>>,
    route: RouteFence,
    welcome: &wire::ServerWelcome,
) -> Result<(), Error> {
    let limits = welcome.limits.ok_or(Error::InvalidArgument)?;
    tokio::task::spawn_blocking(move || {
        let mut guard = device.lock().map_err(|_| Error::Internal)?;
        if let Some(device) = guard.as_mut() {
            device.accept_authenticated_welcome(route)?;
        } else {
            *guard = Some(Device::new(
                route,
                ProxyPolicy::default(),
                PortableTerminals::new(
                    limits.max_terminals.max(1) as usize,
                    limits.retained_output_bytes.max(1) as usize,
                )?,
                NoLoopback,
            ));
        }
        guard
            .as_mut()
            .ok_or(Error::Internal)?
            .configure_terminal_limit(route, limits.max_terminals as usize)
    })
    .await
    .map_err(|_| Error::Internal)?
}

async fn command(
    device: Arc<Mutex<Option<OwnedDevice>>>,
    envelope: wire::Envelope,
    root: PathBuf,
    current: RouteFence,
    capabilities: &wire::Capabilities,
    _maximum_terminals: u32,
) -> Result<wire::Envelope, Error> {
    let claimed = route_from_wire(envelope.fence.clone().ok_or(Error::InvalidArgument)?)?;
    if current.require_current(claimed).is_err() {
        return Ok(rejected(envelope, Error::StaleConnection));
    }
    if !capabilities.terminal {
        return Ok(rejected(envelope, Error::CapabilityDisabled));
    }
    tokio::task::spawn_blocking(move || {
        let mut guard = device.lock().map_err(|_| Error::Internal)?;
        let device = guard.as_mut().ok_or(Error::DeviceUnavailable)?;
        // The accepted-operation ledger runs before the real port's current capacity check.
        wire_terminal::dispatch(device, envelope, &root)
    })
    .await
    .map_err(|_| Error::Internal)?
}

async fn connected(
    connection: &mut Connection,
    route: wire::RouteFence,
    welcome: wire::ServerWelcome,
    device: Arc<Mutex<Option<OwnedDevice>>>,
    settings: &Settings,
) -> Result<(), Error> {
    let current = route_from_wire(route.clone())?;
    let capabilities = welcome.capabilities.ok_or(Error::InvalidArgument)?;
    let limits = welcome.limits.ok_or(Error::InvalidArgument)?;
    let mut sequence = 1;
    connection.send(heartbeat(&route, sequence))?;
    if settings.once {
        let message = tokio::time::timeout(Duration::from_secs(5), connection.receive())
            .await
            .map_err(|_| Error::DeadlineExceeded)??;
        current.require_current(route_from_wire(
            message.fence.ok_or(Error::InvalidArgument)?,
        )?)?;
        if !matches!(message.payload, Some(wire::envelope::Payload::Heartbeat(_))) {
            return Err(Error::InvalidArgument);
        }
        println!("connected heartbeat=ok http_proxy=off");
        return Ok(());
    }
    println!("connected http_proxy=off");
    let mut timer = tokio::time::interval(Duration::from_secs(15));
    timer.tick().await;
    let mut last_received = Instant::now();
    loop {
        tokio::select! {
            signal = tokio::signal::ctrl_c() => { signal.map_err(|_| Error::Io)?; return Ok(()); }
            _ = timer.tick() => {
                if last_received.elapsed() >= Duration::from_secs(45) { return Err(Error::DeviceUnavailable); }
                sequence = sequence.checked_add(1).ok_or(Error::Internal)?;
                connection.send(heartbeat(&route, sequence))?;
            }
            message = connection.receive() => {
                let message = message?;
                current.require_current(route_from_wire(message.fence.clone().ok_or(Error::InvalidArgument)?)?)?;
                last_received = Instant::now();
                match message.payload.as_ref() {
                    Some(wire::envelope::Payload::Heartbeat(_)) => {},
                    Some(wire::envelope::Payload::Command(_)) => {
                        let accepted = wire::Envelope { version: message.version, message_uuid: Some(wire_terminal::new_message_uuid()), fence: message.fence.clone(), operation_uuid: message.operation_uuid.clone(), trace_context: message.trace_context.clone(), payload: Some(wire::envelope::Payload::CommandAccepted(wire::CommandAccepted { state: wire::OperationState::Accepted.into() })) };
                        connection.send(accepted)?;
                        connection.send(command(Arc::clone(&device), message, settings.root.clone(), current, &capabilities, limits.max_terminals).await?)?;
                    }
                    _ => return Err(Error::InvalidArgument),
                }
            }
        }
    }
}

pub(super) async fn run(arguments: &[String]) -> Result<(), Error> {
    let settings = Settings::parse(arguments)?;
    let credentials =
        TlsCredentials::from_files(&settings.ca, &settings.certificate, &settings.key).await?;
    let boot = wire_terminal::new_boot_uuid()?;
    let device = Arc::new(Mutex::new(None));
    let clock = Instant::now();
    let mut reconnect = ReconnectPolicy::default();
    loop {
        let attempt = async {
            let mut connection = transport::connect(
                settings.transport,
                &settings.server,
                &credentials,
                hello(settings.device, boot),
            )
            .await?;
            let envelope = tokio::time::timeout(Duration::from_secs(5), connection.receive())
                .await
                .map_err(|_| Error::DeadlineExceeded)??;
            let (route, welcome) = welcome(envelope, settings.device, boot)?;
            install(
                Arc::clone(&device),
                route_from_wire(route.clone())?,
                &welcome,
            )
            .await?;
            reconnect.established();
            connected(
                &mut connection,
                route,
                welcome,
                Arc::clone(&device),
                &settings,
            )
            .await
        }
        .await;
        if settings.once || attempt.is_ok() {
            return attempt;
        }
        reconnect.disconnected(clock.elapsed());
        if reconnect.take_expired(clock.elapsed()) {
            let device = Arc::clone(&device);
            tokio::task::spawn_blocking(move || {
                device.lock().map_err(|_| Error::Internal)?.take();
                Ok::<_, Error>(())
            })
            .await
            .map_err(|_| Error::Internal)??;
        }
        let jitter = u64::from(clock.elapsed().subsec_nanos()) ^ u64::from(boot.bytes()[0]);
        let delay = reconnect.next_delay(jitter);
        eprintln!("device connection unavailable; reconnecting");
        tokio::select! {
            signal = tokio::signal::ctrl_c() => { signal.map_err(|_| Error::Io)?; return Ok(()); }
            () = tokio::time::sleep(delay) => {}
        }
    }
}

#[cfg(test)]
mod tests;

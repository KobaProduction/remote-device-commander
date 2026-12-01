//! Runtime composition of credentials, bounded outbound connection and native use cases.
use rdc_client_adapters::{
    files::Files,
    http_proxy::ProxyRoutes,
    route_from_wire,
    terminal::PortableTerminals,
    transport::{self, Connection, TlsCredentials, TransportKind},
    wire, wire_files,
    wire_terminal::{self, NoLoopback, OwnedDevice},
};
use rdc_client_application::Device;
use rdc_client_application::reconnect::ReconnectPolicy;
use rdc_client_domain::{BootUuid, DeviceUuid, Error, ProxyPolicy, RouteFence};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Data-only task; any control disconnect drops this guard and aborts the
/// auxiliary socket without terminating a client-owned terminal process.
struct DataTask {
    channel: Option<Vec<u8>>,
    task: Option<tokio::task::JoinHandle<()>>,
    updates: Option<tokio::sync::mpsc::Sender<wire::DataChannelDemand>>,
}
impl DataTask {
    fn new() -> Self {
        Self {
            channel: None,
            task: None,
            updates: None,
        }
    }

    /// One data socket belongs to one authenticated control route. A second
    /// demand must neither kill an active stream nor replay an ended nonce.
    fn reserve_channel(&mut self, channel: Vec<u8>) -> Result<bool, Error> {
        if channel.len() != 16 || channel.iter().all(|byte| *byte == 0) {
            return Err(Error::InvalidArgument);
        }
        if self.task.as_ref().is_some_and(|task| !task.is_finished()) {
            return if self.channel.as_ref() == Some(&channel) {
                Ok(false)
            } else {
                Err(Error::ResourceExhausted)
            };
        }
        if self.channel.as_ref() == Some(&channel) {
            return Err(Error::InvalidArgument);
        }
        self.task.take();
        self.updates = None;
        self.channel = Some(channel);
        Ok(true)
    }

    fn request(
        &mut self,
        endpoint: &str,
        credentials: Arc<TlsCredentials>,
        files: Arc<Mutex<Files>>,
        proxies: Arc<Mutex<ProxyRoutes>>,
        route: wire::RouteFence,
        demand: &wire::DataChannelDemand,
    ) -> Result<(), Error> {
        let channel = demand
            .data_channel_uuid
            .as_ref()
            .ok_or(Error::InvalidArgument)?
            .value
            .clone();
        if !self.reserve_channel(channel)? {
            return self
                .updates
                .as_ref()
                .ok_or(Error::Internal)?
                .try_send(demand.clone())
                .map_err(|_| Error::ResourceExhausted);
        }
        let (sender, updates) = tokio::sync::mpsc::channel(4);
        self.updates = Some(sender);
        let address = endpoint.to_owned();
        let request = demand.clone();
        self.task = Some(tokio::spawn(async move {
            let Ok(socket) =
                transport::connect_data(&address, &credentials, &route, &request).await
            else {
                eprintln!("auxiliary device connection refused or unavailable");
                return;
            };
            if socket.run_streams(files, proxies, updates).await.is_err() {
                eprintln!("auxiliary device stream ended with an error");
            }
        }));
        Ok(())
    }
}
impl Drop for DataTask {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// Shared client-owned runtime ports, without introducing any network listener.
#[derive(Clone)]
struct ClientResources {
    device: Arc<Mutex<Option<OwnedDevice>>>,
    files: Arc<Mutex<Files>>,
    proxies: Arc<Mutex<ProxyRoutes>>,
}

mod profile;

struct Settings {
    server: String,
    transport: TransportKind,
    device: DeviceUuid,
    ca: Option<PathBuf>,
    certificate: Option<PathBuf>,
    key: PathBuf,
    root: PathBuf,
    once: bool,
    enable_http_proxy: bool,
    _profile_lock: Option<profile::ProfileLock>,
}

#[derive(Default)]
struct LaunchArguments<'a> {
    values: BTreeMap<&'a str, &'a str>,
    once: bool,
    enable_http_proxy: bool,
    portable: bool,
}

impl<'a> LaunchArguments<'a> {
    fn parse(arguments: &'a [String]) -> Result<Self, Error> {
        let mut parsed = Self::default();
        let mut iter = arguments.iter();
        while let Some(argument) = iter.next() {
            let key = argument.as_str();
            let switch = match key {
                "--once" => Some(&mut parsed.once),
                "--enable-http-proxy" => Some(&mut parsed.enable_http_proxy),
                "--portable" => Some(&mut parsed.portable),
                _ => None,
            };
            if let Some(flag) = switch {
                if std::mem::replace(flag, true) {
                    return Err(Error::InvalidArgument);
                }
                continue;
            }
            if !matches!(
                key,
                "--server"
                    | "--transport"
                    | "--device-uuid"
                    | "--ca-cert"
                    | "--client-cert"
                    | "--client-key"
                    | "--file-root"
                    | "--data-dir"
                    | "--config"
            ) {
                return Err(Error::InvalidArgument);
            }
            let value = iter.next().ok_or(Error::InvalidArgument)?;
            if value.is_empty()
                || value.starts_with("--")
                || parsed.values.insert(key, value).is_some()
            {
                return Err(Error::InvalidArgument);
            }
        }
        Ok(parsed)
    }

    fn get(&self, key: &str) -> Option<&'a str> {
        self.values.get(key).copied()
    }

    fn required(&self, key: &str) -> Result<&'a str, Error> {
        self.get(key).ok_or(Error::InvalidArgument)
    }

    fn uses_explicit_identity(&self) -> bool {
        self.values.keys().any(|key| {
            matches!(
                *key,
                "--server"
                    | "--transport"
                    | "--device-uuid"
                    | "--client-cert"
                    | "--client-key"
                    | "--file-root"
            )
        })
    }

    fn selects_profile(&self) -> bool {
        self.portable || self.get("--data-dir").is_some() || self.get("--config").is_some()
    }
}

impl Settings {
    fn parse(arguments: &[String]) -> Result<Self, Error> {
        let args = LaunchArguments::parse(arguments)?;
        let settings = if args.uses_explicit_identity() {
            if args.selects_profile() {
                return Err(Error::InvalidArgument);
            }
            Self::explicit(&args)?
        } else {
            Self::configured(&args)?
        };
        transport::validate_endpoint(settings.transport, &settings.server)?;
        if settings.enable_http_proxy
            && (settings.transport != TransportKind::Wss || !cfg!(feature = "http-proxy"))
        {
            return Err(Error::CapabilityDisabled);
        }
        Ok(settings)
    }

    fn explicit(args: &LaunchArguments<'_>) -> Result<Self, Error> {
        let transport = match args.required("--transport")? {
            "grpc" => TransportKind::Grpc,
            "wss" => TransportKind::Wss,
            _ => return Err(Error::InvalidArgument),
        };
        let root = std::fs::canonicalize(args.required("--file-root")?)
            .map_err(|_| Error::InvalidArgument)?;
        if !root.is_dir() {
            return Err(Error::InvalidArgument);
        }
        Ok(Self {
            server: args.required("--server")?.to_owned(),
            transport,
            device: wire_terminal::parse_device_uuid(args.required("--device-uuid")?)?,
            ca: args.get("--ca-cert").map(PathBuf::from),
            certificate: args.get("--client-cert").map(PathBuf::from),
            key: args.required("--client-key")?.into(),
            root,
            once: args.once,
            enable_http_proxy: args.enable_http_proxy,
            _profile_lock: None,
        })
    }

    fn configured(args: &LaunchArguments<'_>) -> Result<Self, Error> {
        let profile = profile::load(args.portable, args.get("--data-dir"), args.get("--config"))?;
        Ok(Self {
            server: profile.server,
            transport: TransportKind::Wss,
            device: wire_terminal::parse_device_uuid(&profile.device_uuid)?,
            ca: args.get("--ca-cert").map(PathBuf::from),
            certificate: None,
            key: profile.key,
            root: profile.root,
            once: args.once,
            enable_http_proxy: args.enable_http_proxy,
            _profile_lock: Some(profile.lock),
        })
    }
}

fn hello(
    device: DeviceUuid,
    boot: BootUuid,
    transport: TransportKind,
    enable_http_proxy: bool,
) -> wire::Envelope {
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
                    files: transport == TransportKind::Wss,
                    http_proxy: transport == TransportKind::Wss && enable_http_proxy,
                    search: false,
                    process_admin: false,
                    shutdown: false,
                }),
                limits: Some(wire::Limits {
                    max_envelope_bytes: 1024 * 1024,
                    max_chunk_bytes: 256 * 1024,
                    max_terminals: 4,
                    max_transfers: if transport == TransportKind::Wss {
                        4
                    } else {
                        0
                    },
                    max_proxy_streams: if transport == TransportKind::Wss && enable_http_proxy {
                        4
                    } else {
                        0
                    },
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
    proxy_enabled: bool,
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
    if (capabilities.http_proxy && !proxy_enabled)
        || capabilities.search
        || capabilities.process_admin
        || capabilities.shutdown
        || limits.max_envelope_bytes > 1024 * 1024
        || limits.max_chunk_bytes > 256 * 1024
        || limits.max_terminals > 4
        || limits.max_transfers > 4
        || limits.max_proxy_streams > (if proxy_enabled { 4 } else { 0 })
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
    resources: ClientResources,
    envelope: wire::Envelope,
    root: PathBuf,
    current: RouteFence,
    capabilities: &wire::Capabilities,
    _maximum_terminals: u32,
) -> Result<wire::Envelope, Error> {
    let ClientResources {
        device,
        files,
        proxies,
    } = resources;
    let claimed = route_from_wire(envelope.fence.clone().ok_or(Error::InvalidArgument)?)?;
    if current.require_current(claimed).is_err() {
        return Ok(rejected(envelope, Error::StaleConnection));
    }
    let proxy_command = matches!(
        &envelope.payload,
        Some(wire::envelope::Payload::Command(command))
            if matches!(
                command.action.as_ref(),
                Some(
                    wire::command::Action::OpenProxy(_)
                    | wire::command::Action::CloseProxy(_)
                    | wire::command::Action::ListProxies(_)
                )
            )
    );
    let file_command = matches!(
        &envelope.payload,
        Some(wire::envelope::Payload::Command(command))
            if matches!(
                command.action.as_ref(),
                Some(
                    wire::command::Action::BeginDownload(_)
                    | wire::command::Action::BeginUpload(_)
                    | wire::command::Action::CompleteUpload(_)
                    | wire::command::Action::GetTransfer(_)
                    | wire::command::Action::CancelTransfer(_)
                )
            )
    );
    if !(if proxy_command {
        capabilities.http_proxy
    } else if file_command {
        capabilities.files
    } else {
        capabilities.terminal
    }) {
        return Ok(rejected(envelope, Error::CapabilityDisabled));
    }
    tokio::task::spawn_blocking(move || {
        if proxy_command {
            let mut proxies = proxies.lock().map_err(|_| Error::Internal)?;
            rdc_client_adapters::http_proxy::dispatch(&mut proxies, envelope)
        } else if file_command {
            let mut files = files.lock().map_err(|_| Error::Internal)?;
            wire_files::dispatch(&mut files, envelope)
        } else {
            let mut guard = device.lock().map_err(|_| Error::Internal)?;
            let device = guard.as_mut().ok_or(Error::DeviceUnavailable)?;
            // The accepted-operation ledger runs before the real OS effect.
            wire_terminal::dispatch(device, envelope, &root)
        }
    })
    .await
    .map_err(|_| Error::Internal)?
}

fn proxy_status(enabled: bool) -> &'static str {
    if enabled { "on" } else { "off" }
}

async fn connected(
    connection: &mut Connection,
    route: wire::RouteFence,
    welcome: wire::ServerWelcome,
    resources: ClientResources,
    credentials: Arc<TlsCredentials>,
    settings: &Settings,
) -> Result<(), Error> {
    let ClientResources {
        device,
        files,
        proxies,
    } = resources;
    let current = route_from_wire(route.clone())?;
    let capabilities = welcome.capabilities.ok_or(Error::InvalidArgument)?;
    let limits = welcome.limits.ok_or(Error::InvalidArgument)?;
    let mut sequence = 1;
    let mut data_task = DataTask::new();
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
        println!(
            "connected heartbeat=ok http_proxy={}",
            proxy_status(settings.enable_http_proxy)
        );
        return Ok(());
    }
    println!(
        "connected http_proxy={}",
        proxy_status(settings.enable_http_proxy)
    );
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
                    Some(wire::envelope::Payload::DataChannelDemand(demand)) => {
                        // This will be reachable only after file/proxy capability
                        // admission is implemented and negotiated on control.
                        if settings.transport != TransportKind::Wss
                            || !(capabilities.files || capabilities.http_proxy)
                        {
                            return Err(Error::CapabilityDisabled);
                        }
                        match data_task.request(
                            &settings.server,
                            Arc::clone(&credentials),
                            Arc::clone(&files),
                            Arc::clone(&proxies),
                            route.clone(),
                            demand,
                        ) {
                            Ok(()) => {},
                            Err(Error::ResourceExhausted) => {
                                // Reject the competing demand without dropping
                                // the control connection or its live data task.
                                eprintln!("auxiliary channel busy; preserving current transfers");
                            },
                            Err(error) => return Err(error),
                        }
                    },
                    Some(wire::envelope::Payload::DataChannelClose(close)) => {
                        if data_task.channel.as_ref().is_some_and(|channel| {
                            close.data_channel_uuid.as_ref().is_some_and(|id| id.value == *channel)
                        }) {
                            data_task = DataTask::new();
                        }
                    },
                    Some(wire::envelope::Payload::Command(_)) => {
                        let accepted = wire::Envelope { version: message.version, message_uuid: Some(wire_terminal::new_message_uuid()), fence: message.fence.clone(), operation_uuid: message.operation_uuid.clone(), trace_context: message.trace_context.clone(), payload: Some(wire::envelope::Payload::CommandAccepted(wire::CommandAccepted { state: wire::OperationState::Accepted.into() })) };
                        connection.send(accepted)?;
                        connection.send(command(
                            ClientResources {
                                device: Arc::clone(&device),
                                files: Arc::clone(&files),
                                proxies: Arc::clone(&proxies),
                            },
                            message,
                            settings.root.clone(),
                            current,
                            &capabilities,
                            limits.max_terminals
                        ).await?)?;
                    }
                    _ => return Err(Error::InvalidArgument),
                }
            }
        }
    }
}

pub(super) async fn run(arguments: &[String]) -> Result<(), Error> {
    let settings = Settings::parse(arguments).inspect_err(|_| {
        eprintln!("Invalid, unavailable or busy client profile. Use --help for the required approved identity and launch options.");
    })?;
    let credentials = Arc::new(match settings.transport {
        TransportKind::Wss => {
            if settings.certificate.is_some() {
                return Err(Error::InvalidArgument);
            }
            TlsCredentials::from_wss_files(settings.ca.as_deref(), &settings.key).await?
        }
        TransportKind::Grpc => {
            TlsCredentials::from_files(
                settings.ca.as_deref().ok_or(Error::InvalidArgument)?,
                settings
                    .certificate
                    .as_deref()
                    .ok_or(Error::InvalidArgument)?,
                &settings.key,
            )
            .await?
        }
    });
    let boot = wire_terminal::new_boot_uuid()?;
    let device = Arc::new(Mutex::new(None));
    let files = Arc::new(Mutex::new(Files::open(&settings.root)?));
    let proxies = Arc::new(Mutex::new(ProxyRoutes::new(settings.enable_http_proxy)));
    let resources = ClientResources {
        device,
        files,
        proxies,
    };
    let clock = Instant::now();
    let mut reconnect = ReconnectPolicy::default();
    loop {
        let attempt = async {
            let mut connection = transport::connect(
                settings.transport,
                &settings.server,
                &credentials,
                hello(
                    settings.device,
                    boot,
                    settings.transport,
                    settings.enable_http_proxy,
                ),
            )
            .await?;
            let envelope = tokio::time::timeout(Duration::from_secs(5), connection.receive())
                .await
                .map_err(|_| Error::DeadlineExceeded)??;
            let (route, welcome) =
                welcome(envelope, settings.device, boot, settings.enable_http_proxy)?;
            install(
                Arc::clone(&resources.device),
                route_from_wire(route.clone())?,
                &welcome,
            )
            .await?;
            resources
                .proxies
                .lock()
                .map_err(|_| Error::Internal)?
                .reset_routes();
            reconnect.established();
            connected(
                &mut connection,
                route,
                welcome,
                resources.clone(),
                Arc::clone(&credentials),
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
            let device = Arc::clone(&resources.device);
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

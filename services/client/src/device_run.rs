//! Runtime composition of credentials, bounded outbound connection and native use cases.
use remote_device_commander_adapters::{
    files::Files,
    http_proxy::ProxyRoutes,
    route_from_wire,
    terminal::PortableTerminals,
    transport::{self, Connection, TlsCredentials, TransportKind},
    wire, wire_files,
    wire_terminal::{self, NoLoopback, OwnedDevice},
};
use remote_device_commander_application::Device;
use remote_device_commander_application::reconnect::ReconnectPolicy;
use remote_device_commander_domain::{BootUuid, DeviceUuid, Error, ProxyPolicy, RouteFence};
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

mod console;
mod profile;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum LaunchMode {
    #[default]
    Run,
    Once,
    Init,
    Register,
    Unregister,
    Local(profile::LocalAction),
}

fn launch_mode(flag: &str) -> Option<LaunchMode> {
    match flag {
        "--once" => Some(LaunchMode::Once),
        "--init" => Some(LaunchMode::Init),
        "--unregister" => Some(LaunchMode::Unregister),
        "--status" => Some(LaunchMode::Local(profile::LocalAction::Status)),
        "--logout" => Some(LaunchMode::Local(profile::LocalAction::Logout)),
        "--resume" => Some(LaunchMode::Local(profile::LocalAction::Resume)),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IdentityMode {
    Explicit,
    Service,
    Existing,
    Generated,
}

struct Settings {
    server: String,
    transport: TransportKind,
    device: DeviceUuid,
    ca: Option<PathBuf>,
    certificate: Option<PathBuf>,
    key: profile::KeySource,
    root: PathBuf,
    working_directory: PathBuf,
    state_directory: Option<PathBuf>,
    mode: LaunchMode,
    enable_http_proxy: bool,
    console_mode: ConsoleMode,
    _profile_lock: Option<profile::ProfileLock>,
    identity: IdentityMode,
    device_uuid: String,
    relink: bool,
    temporary: bool,
}

#[derive(Default, PartialEq, Eq)]
enum ConnectionLifetime {
    #[default]
    Persistent,
    Temporary,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ConsoleMode {
    #[default]
    Summary,
    Verbose,
}

#[derive(Default)]
struct LaunchArguments<'a> {
    values: BTreeMap<&'a str, &'a str>,
    mode: LaunchMode,
    enable_http_proxy: bool,
    console_mode: ConsoleMode,
    portable: bool,
    relink: bool,
    lifetime: ConnectionLifetime,
}

impl<'a> LaunchArguments<'a> {
    fn parse(arguments: &'a [String]) -> Result<Self, Error> {
        let mut parsed = Self::default();
        let mut iter = arguments.iter();
        while let Some(argument) = iter.next() {
            let key = argument.as_str();
            if let Some(mode) = launch_mode(key) {
                if parsed.mode != LaunchMode::Run {
                    return Err(Error::InvalidArgument);
                }
                parsed.mode = mode;
                continue;
            }
            if key == "--temporary" {
                if parsed.lifetime == ConnectionLifetime::Temporary {
                    return Err(Error::InvalidArgument);
                }
                parsed.lifetime = ConnectionLifetime::Temporary;
                continue;
            }
            if key == "--verbose" {
                if parsed.console_mode == ConsoleMode::Verbose {
                    return Err(Error::InvalidArgument);
                }
                parsed.console_mode = ConsoleMode::Verbose;
                continue;
            }
            let switch = match key {
                "--enable-http-proxy" => Some(&mut parsed.enable_http_proxy),
                "--portable" => Some(&mut parsed.portable),
                "--pair" => Some(&mut parsed.relink),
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
                "--transport" | "--device-uuid" | "--client-cert" | "--client-key"
            )
        })
    }

    fn selects_profile(&self) -> bool {
        self.portable || self.get("--data-dir").is_some() || self.get("--config").is_some()
    }
}

fn manage_local(action: profile::LocalAction, args: &LaunchArguments<'_>) -> Result<(), Error> {
    if args.enable_http_proxy
        || args.console_mode == ConsoleMode::Verbose
        || args.relink
        || args.lifetime == ConnectionLifetime::Temporary
        || args
            .values
            .keys()
            .any(|key| !matches!(*key, "--data-dir" | "--config"))
    {
        eprintln!(
            "Local management accepts only --portable, --data-dir or canonical --config selectors."
        );
        return Err(Error::InvalidArgument);
    }
    profile::manage(
        action,
        args.portable,
        args.get("--data-dir"),
        args.get("--config"),
    )
}

impl Settings {
    fn from_arguments(args: &LaunchArguments<'_>) -> Result<Self, Error> {
        if args.mode == LaunchMode::Unregister
            && (args.get("--config").is_none() || args.relink || args.uses_explicit_identity())
        {
            return Err(Error::InvalidArgument);
        }
        if matches!(args.mode, LaunchMode::Local(_)) {
            return Err(Error::InvalidArgument);
        }
        if args.lifetime == ConnectionLifetime::Temporary
            && (!args.portable
                || args.relink
                || args.mode != LaunchMode::Run
                || args.uses_explicit_identity()
                || args.get("--config").is_some()
                || args.get("--data-dir").is_some())
        {
            return Err(Error::InvalidArgument);
        }
        if args.relink && (args.mode == LaunchMode::Init || args.get("--config").is_some()) {
            return Err(Error::InvalidArgument);
        }
        if args.enable_http_proxy && !cfg!(feature = "http-proxy") {
            return Err(Error::CapabilityDisabled);
        }
        let settings = if args.uses_explicit_identity() {
            if args.selects_profile() || args.mode == LaunchMode::Init || args.relink {
                return Err(Error::InvalidArgument);
            }
            Self::explicit(args)?
        } else {
            Self::configured(args)?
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
            key: profile::KeySource::Separate(args.required("--client-key")?.into()),
            root,
            working_directory: std::env::current_dir().map_err(|_| Error::Io)?,
            state_directory: None,
            mode: args.mode,
            enable_http_proxy: args.enable_http_proxy,
            console_mode: args.console_mode,
            _profile_lock: None,
            identity: IdentityMode::Explicit,
            device_uuid: args.required("--device-uuid")?.to_owned(),
            relink: false,
            temporary: false,
        })
    }

    fn configured(args: &LaunchArguments<'_>) -> Result<Self, Error> {
        let profile = profile::load_or_prepare(
            args.portable,
            args.get("--data-dir"),
            args.get("--config"),
            args.get("--server"),
            args.get("--file-root"),
        )?;
        if args.lifetime == ConnectionLifetime::Temporary && !profile.fresh {
            eprintln!("Temporary mode requires a fresh portable directory.");
            return Err(Error::InvalidArgument);
        }
        Ok(Self {
            server: profile.server,
            transport: TransportKind::Wss,
            device: wire_terminal::parse_device_uuid(&profile.device_uuid)?,
            ca: args.get("--ca-cert").map(PathBuf::from),
            certificate: None,
            key: profile.key,
            root: profile.root,
            working_directory: std::env::current_dir().map_err(|_| Error::Io)?,
            state_directory: Some(profile.directory),
            mode: args.mode,
            enable_http_proxy: args.enable_http_proxy,
            console_mode: args.console_mode,
            _profile_lock: Some(profile.lock),
            identity: if profile.fresh {
                IdentityMode::Generated
            } else if args.get("--config").is_some() {
                IdentityMode::Service
            } else {
                IdentityMode::Existing
            },
            device_uuid: profile.device_uuid,
            relink: args.relink,
            temporary: args.lifetime == ConnectionLifetime::Temporary,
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
                client_version: option_env!("RDC_BUILD_VERSION")
                    .unwrap_or(env!("CARGO_PKG_VERSION"))
                    .into(),
                release_channel: option_env!("RDC_RELEASE_CHANNEL").unwrap_or("").into(),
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
                    max_terminals: 10,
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
        || limits.max_terminals > 10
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
            processed_results: None,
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
                handler_duration_us: None,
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

async fn dispatch_command(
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
            remote_device_commander_adapters::http_proxy::dispatch(&mut proxies, envelope)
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

async fn command(
    resources: ClientResources,
    envelope: wire::Envelope,
    root: PathBuf,
    current: RouteFence,
    capabilities: &wire::Capabilities,
    maximum_terminals: u32,
) -> Result<wire::Envelope, Error> {
    let started = Instant::now();
    let mut reply = dispatch_command(
        resources,
        envelope,
        root,
        current,
        capabilities,
        maximum_terminals,
    )
    .await?;
    if let Some(wire::envelope::Payload::CommandResult(result)) = reply.payload.as_mut() {
        // Monotonic handler time includes local queue/dispatch overhead,
        // not child-process lifetime or a device wall-clock timestamp.
        result.handler_duration_us = u64::try_from(started.elapsed().as_micros()).ok();
    }
    Ok(reply)
}

fn proxy_status(enabled: bool) -> &'static str {
    if enabled { "on" } else { "off" }
}

async fn check_once(
    connection: &mut Connection,
    current: RouteFence,
    proxy: bool,
) -> Result<(), Error> {
    let message = tokio::time::timeout(Duration::from_secs(5), connection.receive())
        .await
        .map_err(|_| Error::DeadlineExceeded)??;
    current.require_current(route_from_wire(
        message.fence.ok_or(Error::InvalidArgument)?,
    )?)?;
    if !matches!(message.payload, Some(wire::envelope::Payload::Heartbeat(_))) {
        return Err(Error::InvalidArgument);
    }
    println!("connected heartbeat=ok http_proxy={}", proxy_status(proxy));
    Ok(())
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
    if settings.mode == LaunchMode::Once {
        return check_once(connection, current, settings.enable_http_proxy).await;
    }
    println!(
        "connected http_proxy={}",
        proxy_status(settings.enable_http_proxy)
    );
    console::status("connection", "Online · waiting for remote calls", "32");
    let mut console = console::Console::new(settings.console_mode == ConsoleMode::Verbose);
    console.transmitted(connection.sent_results());
    console.show();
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
                    Some(wire::envelope::Payload::Heartbeat(heartbeat)) => { console.transmitted(connection.sent_results()); console.heartbeat(heartbeat); },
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
                        console.received(&message);
                        let accepted = wire::Envelope { version: message.version, message_uuid: Some(wire_terminal::new_message_uuid()), fence: message.fence.clone(), operation_uuid: message.operation_uuid.clone(), trace_context: message.trace_context.clone(), payload: Some(wire::envelope::Payload::CommandAccepted(wire::CommandAccepted { state: wire::OperationState::Accepted.into() })) };
                        connection.send(accepted)?;
                        let result = command(
                            ClientResources {
                                device: Arc::clone(&device),
                                files: Arc::clone(&files),
                                proxies: Arc::clone(&proxies),
                            },
                            message,
                            settings.working_directory.clone(),
                            current,
                            &capabilities,
                            limits.max_terminals
                        ).await?;
                        console.handled(&result);
                        connection.send(result)?;
                        console.queued(connection.sent_results());
                    }
                    _ => return Err(Error::InvalidArgument),
                }
            }
        }
    }
}

fn startup_summary(settings: &Settings) {
    if settings.console_mode == ConsoleMode::Verbose {
        console::status(
            "console",
            "Verbose mode: local command/output text may contain sensitive data.",
            "33",
        );
    }
    eprintln!("[config] Server: {}", settings.server);
    eprintln!("[identity] Device UUID: {}", settings.device_uuid);
    eprintln!(
        "[identity] Key: {} ({})",
        settings.key.path().display(),
        if settings.identity == IdentityMode::Generated {
            "generated P-256"
        } else {
            "existing"
        }
    );
    if settings.identity != IdentityMode::Explicit {
        eprintln!(
            "[config] Profile: {}",
            settings
                .key
                .path()
                .parent()
                .unwrap_or(settings.key.path())
                .display()
        );
        if settings.identity == IdentityMode::Generated {
            eprintln!("[identity] Native UUID and signed public enrollment request created.");
        }
    }
    eprintln!(
        "[config] Working directory: {}",
        settings.working_directory.display()
    );
    eprintln!("[config] File root: {}", settings.root.display());
    eprintln!(
        "[config] Platform: {}/{}; HTTP proxy: {}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        proxy_status(settings.enable_http_proxy)
    );
}

#[cfg(feature = "wss")]
async fn prepare_pairing(settings: &Settings, credentials: &TlsCredentials) -> Result<(), Error> {
    use transport::pairing::PairingError;
    if settings.transport != TransportKind::Wss
        || !matches!(
            settings.identity,
            IdentityMode::Existing | IdentityMode::Generated
        )
    {
        return Ok(());
    }
    eprintln!(
        "[pairing] Checking device registration at {}",
        settings.server
    );
    let saved_csr = match &settings.key {
        profile::KeySource::Document { document, .. } => Some(document.csr()?),
        profile::KeySource::Separate(_) => None,
    };
    let pairing = transport::pairing::pair(
        &settings.server,
        credentials,
        settings.device,
        settings.relink,
        settings.temporary,
        saved_csr.as_deref(),
        |offer| {
            // The one-time link is a local console credential, not telemetry.
            console::status(
                "pairing",
                "Open this private link or enter the code in Add device:",
                "36",
            );
            eprintln!("{}", offer.url);
            eprintln!("Verification code: {}", offer.code);
            eprintln!(
                "[pairing] Confirm this device within {} seconds. Waiting for approval...",
                offer.expires_seconds
            );
        },
    );
    let outcome = tokio::select! {
        result = pairing => result,
        signal = tokio::signal::ctrl_c() => {
            signal.map_err(|_| Error::Io)?;
            eprintln!("[pairing] Cancelled; the saved device identity is preserved.");
            return Err(Error::Unauthenticated);
        }
    };
    match outcome {
        Ok(()) => {
            console::status(
                "pairing",
                if settings.mode == LaunchMode::Register {
                    "Device registered. Starting the service..."
                } else {
                    "Device registration approved. Connecting control WSS..."
                },
                "32",
            );
            Ok(())
        }
        Err(error) => {
            eprintln!(
                "[pairing] Registration not completed: {error:?}. Profile preserved; restart to retry. No remote access was enabled by this client."
            );
            Err(match error {
                PairingError::Transport(error) => error,
                PairingError::Expired => Error::DeadlineExceeded,
                PairingError::Busy => Error::ResourceExhausted,
                _ => Error::Unauthenticated,
            })
        }
    }
}

#[cfg(not(feature = "wss"))]
async fn prepare_pairing(_settings: &Settings, _credentials: &TlsCredentials) -> Result<(), Error> {
    Ok(())
}

async fn credentials(settings: &Settings) -> Result<Arc<TlsCredentials>, Error> {
    Ok(Arc::new(match settings.transport {
        TransportKind::Wss => {
            if settings.certificate.is_some() {
                return Err(Error::InvalidArgument);
            }
            match &settings.key {
                profile::KeySource::Separate(path) => {
                    TlsCredentials::from_wss_files(
                        settings.ca.as_deref(),
                        path,
                        &settings.server,
                        settings.device,
                    )
                    .await?
                }
                profile::KeySource::Document { document, .. } => {
                    TlsCredentials::from_wss_document(settings.ca.as_deref(), document).await?
                }
            }
        }
        TransportKind::Grpc => {
            TlsCredentials::from_files(
                settings.ca.as_deref().ok_or(Error::InvalidArgument)?,
                settings
                    .certificate
                    .as_deref()
                    .ok_or(Error::InvalidArgument)?,
                settings.key.path(),
            )
            .await?
        }
    }))
}

fn runtime_resources(settings: &Settings) -> Result<ClientResources, Error> {
    Ok(ClientResources {
        device: Arc::new(Mutex::new(None)),
        files: Arc::new(Mutex::new(Files::open_with_profile(
            &settings.root,
            settings.state_directory.as_deref(),
        )?)),
        proxies: Arc::new(Mutex::new(ProxyRoutes::new(settings.enable_http_proxy))),
    })
}

#[cfg(feature = "wss")]
async fn unregister(settings: &Settings) -> Result<(), Error> {
    let credentials = credentials(settings).await?;
    let device = wire::Uuid {
        value: settings.device.bytes().to_vec(),
    };
    transport::unregister(&settings.server, &credentials, &device).await?;
    eprintln!("Device registration retired.");
    Ok(())
}

#[cfg(not(feature = "wss"))]
async fn unregister(_settings: &Settings) -> Result<(), Error> {
    Err(Error::CapabilityDisabled)
}

/// MSI supplies the per-user folder explicitly. The installer service's
/// environment may differ from that of the impersonated desktop user.
#[cfg(windows)]
async fn uninstall_msi(
    directory: &str,
    retire: impl AsyncFnOnce(&Settings) -> Result<(), Error>,
) -> Result<(), Error> {
    let path = PathBuf::from(directory).join("device.json");
    if !path.is_absolute() {
        return Err(Error::InvalidArgument);
    }
    if !path.try_exists().map_err(|_| Error::Io)? {
        return Ok(());
    }
    let arguments = [
        "--unregister".into(),
        "--data-dir".into(),
        directory.into(),
        "--config".into(),
        path.to_str().ok_or(Error::InvalidArgument)?.into(),
        // Retirement does not need access to the original transfer directory.
        "--file-root".into(),
        directory.into(),
    ];
    let settings = Settings::from_arguments(&LaunchArguments::parse(&arguments)?)?;
    retire(&settings).await?;
    // Keep the lock until the acknowledged identity is out of the startup path.
    let archive = path.with_file_name(format!("device.revoked.{}", settings.device_uuid));
    if archive.try_exists().map_err(|_| Error::Io)? {
        return Err(Error::Io);
    }
    std::fs::rename(path, archive).map_err(|_| Error::Io)
}

#[cfg(all(target_os = "linux", feature = "wss"))]
fn registration_arguments(options: &[String]) -> Result<Vec<String>, Error> {
    let server = match options {
        [] => "https://remote-device-commander.koba.nexus",
        [flag, origin] if flag == "--server" && origin.starts_with("https://") => origin,
        _ => {
            eprintln!("Usage: remote-device-commander register [--server HTTPS_ORIGIN]");
            return Err(Error::InvalidArgument);
        }
    };
    Ok([
        "--data-dir",
        "/var/lib/remote-device-commander",
        "--file-root",
        "/var/lib/remote-device-commander/files",
        "--server",
        server,
    ]
    .map(String::from)
    .into())
}

pub(super) async fn run(arguments: &[String]) -> Result<(), Error> {
    eprintln!(
        "Remote Device Commander Client v{}",
        option_env!("RDC_BUILD_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))
    );
    #[cfg(windows)]
    if let [flag, directory] = arguments
        && flag == "--msi-uninstall"
    {
        return uninstall_msi(directory, unregister).await;
    }
    #[cfg(all(target_os = "linux", feature = "wss"))]
    if let [command, options @ ..] = arguments
        && command == "register"
    {
        let flags = registration_arguments(options)?;
        let mut args = LaunchArguments::parse(&flags)?;
        args.mode = LaunchMode::Register;
        let settings = Settings::from_arguments(&args).inspect_err(|_| {
            eprintln!("Run register as root with the service stopped. Check the installed profile and server.");
        })?;
        startup_summary(&settings);
        // Keep an interrupted first pairing out of the boot path until approved.
        let pending = std::path::Path::new("/var/lib/remote-device-commander/registration.pending");
        if matches!(settings.identity, IdentityMode::Generated) {
            std::fs::File::create_new(pending).map_err(|_| Error::Io)?;
        }
        run_profile(settings).await?;
        if pending.try_exists().map_err(|_| Error::Io)? {
            std::fs::remove_file(pending).map_err(|_| Error::Io)?;
        }
        return Ok(());
    }
    let args = LaunchArguments::parse(arguments)?;
    if let LaunchMode::Local(action) = args.mode {
        return manage_local(action, &args);
    }
    let settings = Settings::from_arguments(&args).inspect_err(|_| {
        eprintln!("Invalid, missing or busy device profile. Use --server https://your-rdc-server on first run; existing profiles must not be overwritten. See --help.");
    })?;
    startup_summary(&settings);
    if settings.mode == LaunchMode::Unregister {
        return unregister(&settings).await;
    }
    run_profile(settings).await
}

async fn run_profile(settings: Settings) -> Result<(), Error> {
    if let Some(result) = paused_result(&settings) {
        return result;
    }
    let credentials = credentials(&settings).await.inspect_err(|error| {
        eprintln!("[identity] Unable to load or validate device key: {error:?}");
    })?;
    if settings.mode == LaunchMode::Init {
        eprintln!("[setup] Local profile ready. No server connection was requested.");
        return Ok(());
    }
    if settings.mode == LaunchMode::Register {
        return prepare_pairing(&settings, &credentials).await;
    }
    let resources = runtime_resources(&settings)?;
    prepare_pairing(&settings, &credentials).await?;
    let boot = wire_terminal::new_boot_uuid()?;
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
        if settings.temporary || settings.mode == LaunchMode::Once || attempt.is_ok() {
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
        if let Err(error) = &attempt {
            eprintln!(
                "[connection] {}: {error:?}; retrying in {}s",
                settings.server,
                delay.as_secs_f32()
            );
        }
        tokio::select! {
            signal = tokio::signal::ctrl_c() => { signal.map_err(|_| Error::Io)?; return Ok(()); }
            () = tokio::time::sleep(delay) => {}
        }
    }
}

fn paused_result(settings: &Settings) -> Option<Result<(), Error>> {
    if !settings.key.connection_paused() || settings.mode == LaunchMode::Init {
        return None;
    }
    eprintln!("[connection] Local connection disabled. Run --resume before connecting.");
    if settings.relink || matches!(settings.mode, LaunchMode::Once | LaunchMode::Register) {
        Some(Err(Error::Unauthenticated))
    } else {
        Some(Ok(()))
    }
}

#[cfg(test)]
mod tests;

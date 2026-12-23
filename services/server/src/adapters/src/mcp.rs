//! Minimal authenticated MCP tool surface backed by the real device transport.
//! No server-local shell execution and no service-principal bypass.
mod oauth;
mod terminal;
use terminal::{ReadOptions, session_payload, terminal_failure};

pub use oauth::McpOAuth;

use crate::http::ServiceCredential;
use axum::{
    Router,
    body::Body,
    extract::State,
    http::{Request, StatusCode},
    middleware::{self, Next},
    response::Response,
};
use rdc_server_application::{
    Inventory, InventoryPage,
    activity::{
        ACCOUNT_LIMIT, ActivityRepository, OperationKind, OperationOutcome, OperationRecord,
        UsageCounts, UsageStats,
    },
    control::{StartRequest, TerminalControl},
    files::{FileControl, FileError},
    proxy::{ProxyControl, ProxyError, ProxyRequestInput},
    terminals::TerminalError,
};
use rdc_server_domain::{
    DeviceUuid, PrincipalRef,
    route::{ProxySessionUuid, TerminalSessionUuid},
};
use rmcp::{
    handler::server::{
        common::{AsRequestContext, FromContextPart},
        wrapper::Parameters,
    },
    model::{CallToolResult, ContentBlock},
    schemars, tool, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde::Deserialize;
use serde_json::json;
use std::{
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateTerminalRequest {
    /// UUID of an enrolled device, explicitly selected.
    device_id: String,
    /// Optional device-local working directory.
    working_directory: Option<String>,
    /// Wait for initial output, in milliseconds (default 1000, capped at 3000).
    /// The interactive shell remains running if the wait expires.
    timeout_ms: Option<u32>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ReadOutputRequest {
    /// UUID of the device that owns the terminal.
    device_id: String,
    /// Explicit UUID returned by `create_terminal`.
    sid: String,
    /// Pass `next_cursor` from a previous response unchanged. Omit to read from the beginning.
    cursor: Option<String>,
    /// Read up to this many recent lines instead of a cursor (1 to 1000).
    tail_lines: Option<u32>,
    /// Maximum output bytes (4 to 8192, default 4096).
    max_bytes: Option<u32>,
    /// Bounded wait for output, milliseconds (default 0, capped at 3000).
    timeout_ms: Option<u32>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct InteractRequest {
    /// Explicit authorized device UUID.
    device_id: String,
    /// Full terminal session UUID returned by `create_terminal`.
    sid: String,
    /// Input text, including a newline when the shell should execute a command.
    input: String,
    /// Pass `next_cursor` unchanged; omit to read output produced since this input.
    cursor: Option<String>,
    /// Maximum output bytes (4 to 8192, default 4096).
    max_bytes: Option<u32>,
    /// Wait for new output (default 1000 ms, capped at 3000 ms).
    timeout_ms: Option<u32>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListSessionsRequest {
    /// Explicit authorized device UUID.
    device_id: String,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct TerminateRequest {
    /// UUID of the device that owns the terminal.
    device_id: String,
    /// Explicit managed terminal UUID, not an OS PID.
    sid: String,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct DownloadFileRequest {
    /// Enrolled device UUID with a current file-capable WSS connection.
    device_id: String,
    /// File path under the operator-configured device root.
    path: String,
    /// Maximum permitted complete result size in bytes, 1–1048576.
    max_bytes: Option<u32>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct OpenProxyRequest {
    /// An explicitly selected authorized device UUID.
    device_id: String,
    /// Local HTTP port on the RDC Client device.
    port: u16,
    /// Optional local origin path prefix; defaults to /.
    base_path: Option<String>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ProxyHttpRequest {
    /// An enrolled device with local proxy enabled at startup.
    device_id: String,
    /// Explicit route UUID obtained from `proxy_open`.
    proxy_session_uuid: String,
    /// Origin HTTP method, such as GET or POST.
    method: String,
    /// Relative origin-form path and optional query.
    path: String,
    /// Explicit local service HTTP headers; no RDC token is injected.
    headers: Option<std::collections::BTreeMap<String, String>>,
    /// Optional request body as Base64, limited to 64 KiB.
    body_base64: Option<String>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct CloseProxyRequest {
    device_id: String,
    proxy_session_uuid: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct UploadFileRequest {
    /// Explicit enrolled device UUID with a current file-capable WSS connection.
    device_id: String,
    /// File path relative to the operator-configured device root.
    path: String,
    /// Base64 representation of at most 256 KiB of file content.
    data_base64: String,
    /// Defaults false to reject accidental replacement of an existing file.
    overwrite: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct UsageStatsRequest {
    /// Optional device UUID; filter only the caller's own retained history.
    device_id: Option<String>,
}

/// A principal inserted exclusively by verified server-side authentication.
#[derive(Clone)]
struct McpCaller(PrincipalRef);

impl<C: AsRequestContext> FromContextPart<C> for McpCaller {
    fn from_context_part(context: &mut C) -> Result<Self, rmcp::ErrorData> {
        // Streamable HTTP supplies server-owned request parts, not client JSON
        // metadata. Only our authentication middleware can install this type.
        context
            .as_request_context()
            .extensions
            .get::<axum::http::request::Parts>()
            .and_then(|parts| parts.extensions.get::<Self>())
            .cloned()
            .ok_or_else(|| rmcp::ErrorData::invalid_request("Authentication required", None))
    }
}

/// Stateless per-request MCP handler sharing the same registry and gateway as HTTP.
#[derive(Clone)]
pub struct McpTools {
    inventory: Arc<Inventory>,
    terminals: Arc<TerminalControl>,
    files: Arc<FileControl>,
    proxy: Arc<ProxyControl>,
    metrics: crate::telemetry::OperationMetrics,
    activity: Option<Arc<dyn ActivityRepository>>,
}

fn parse_device(value: &str) -> Result<DeviceUuid, String> {
    let uuid = Uuid::parse_str(value).map_err(|_| "INVALID_ARGUMENT".to_owned())?;
    DeviceUuid::new(uuid).map_err(|_| "INVALID_ARGUMENT".to_owned())
}
fn parse_terminal(value: &str) -> Result<TerminalSessionUuid, String> {
    let uuid = Uuid::parse_str(value).map_err(|_| "INVALID_ARGUMENT".to_owned())?;
    TerminalSessionUuid::new(uuid).map_err(|_| "INVALID_ARGUMENT".to_owned())
}
fn parse_target(device: &str, sid: &str) -> Result<(DeviceUuid, TerminalSessionUuid), String> {
    Ok((parse_device(device)?, parse_terminal(sid)?))
}

fn mapped_error(error: TerminalError) -> &'static str {
    match error {
        TerminalError::InvalidInput => "INVALID_ARGUMENT",
        TerminalError::NotFound => "NOT_FOUND",
        TerminalError::DeviceUnavailable => "DEVICE_UNAVAILABLE",
        TerminalError::CapabilityDisabled => "CAPABILITY_DISABLED",
        TerminalError::SessionNotFound => "SESSION_NOT_FOUND",
        TerminalError::ResourceExhausted => "RESOURCE_EXHAUSTED",
        TerminalError::CursorGap { .. } => "CURSOR_GAP",
        TerminalError::OperationConflict => "OPERATION_CONFLICT",
        TerminalError::OutcomeIndeterminate => "OUTCOME_INDETERMINATE",
        TerminalError::Unavailable => "INTERNAL",
    }
}
fn proxy_error(error: ProxyError) -> &'static str {
    match error {
        ProxyError::InvalidInput => "INVALID_ARGUMENT",
        ProxyError::NotFound => "NOT_FOUND",
        ProxyError::DeviceUnavailable => "DEVICE_UNAVAILABLE",
        ProxyError::CapabilityDisabled => "CAPABILITY_DISABLED",
        ProxyError::ResourceExhausted => "RESOURCE_EXHAUSTED",
        ProxyError::OutcomeIndeterminate => "OUTCOME_INDETERMINATE",
        ProxyError::Unavailable => "UNAVAILABLE",
    }
}
fn parse_proxy(value: &str) -> Result<ProxySessionUuid, String> {
    let id = Uuid::parse_str(value).map_err(|_| "INVALID_ARGUMENT".to_owned())?;
    ProxySessionUuid::new(id).map_err(|_| "INVALID_ARGUMENT".to_owned())
}
fn file_error(error: FileError) -> &'static str {
    match error {
        FileError::InvalidInput => "INVALID_ARGUMENT",
        FileError::NotFound => "NOT_FOUND",
        FileError::DeviceUnavailable => "DEVICE_UNAVAILABLE",
        FileError::CapabilityDisabled => "CAPABILITY_DISABLED",
        FileError::ResourceExhausted => "RESOURCE_EXHAUSTED",
        FileError::OutcomeIndeterminate => "OUTCOME_INDETERMINATE",
        FileError::TransferConflict => "TRANSFER_CONFLICT",
        FileError::IntegrityMismatch => "INTEGRITY_MISMATCH",
        FileError::Unavailable => "UNAVAILABLE",
    }
}
fn tool_outcome(result: &CallToolResult) -> crate::telemetry::Outcome {
    if result.is_error == Some(true) {
        crate::telemetry::Outcome::Error
    } else {
        crate::telemetry::Outcome::Ok
    }
}

const CONTROL_DISABLED: &str = "CONTROL_DISABLED: Agent control is disabled in the RDC panel. Ask the user to enable agent control for this device in Devices.";

fn failed(message: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message.into())])
}
fn succeeded(value: &serde_json::Value) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(value.to_string())])
}

fn usage_counts_payload(counts: &UsageCounts) -> serde_json::Value {
    json!({
        "total": counts.total(),
        "ok": counts.ok,
        "error": counts.error,
        "mean_duration_ms": counts.mean_duration_ms(),
        "max_duration_ms": counts.max_duration_ms,
    })
}

fn usage_stats_payload(stats: &UsageStats, device: Option<DeviceUuid>) -> serde_json::Value {
    let by_tool = stats
        .by_tool
        .iter()
        .map(|(operation, counts)| (operation.key(), usage_counts_payload(counts)))
        .collect::<std::collections::BTreeMap<_, _>>();
    let counts = &stats.counts;
    json!({
        "scope": "retained_completed_mcp_responses",
        "device_id": device.map(DeviceUuid::value),
        "retention_limit": ACCOUNT_LIMIT,
        "total": counts.total(),
        "ok": counts.ok,
        "error": counts.error,
        "mean_duration_ms": counts.mean_duration_ms(),
        "max_duration_ms": counts.max_duration_ms,
        "first_recorded_unix_ms": stats.first_recorded_unix_ms,
        "last_recorded_unix_ms": stats.last_recorded_unix_ms,
        "by_tool": by_tool,
    })
}

impl McpTools {
    async fn observe_tool(
        &self,
        caller: &PrincipalRef,
        operation: OperationKind,
        device_uuid: Option<DeviceUuid>,
        future: impl Future<Output = CallToolResult>,
    ) -> CallToolResult {
        let started = Instant::now();
        let guarded = async {
            if let Some(device) = device_uuid {
                match self.inventory.control_enabled(caller, device).await {
                    Ok(false) => return failed(CONTROL_DISABLED),
                    Ok(true) | Err(rdc_server_application::UseCaseError::NotFound) => {}
                    Err(_) => return failed("DEVICE_UNAVAILABLE"),
                }
            }
            future.await
        };
        let result = self
            .metrics
            .observe("mcp", operation.key(), guarded, tool_outcome)
            .await;
        if let Some(activity) = &self.activity {
            let record = OperationRecord {
                operation,
                device_uuid,
                outcome: if result.is_error == Some(true) {
                    OperationOutcome::Error
                } else {
                    OperationOutcome::Ok
                },
                duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            };
            // Diagnostic history must not turn a completed mutation into a retryable failure.
            if !matches!(
                tokio::time::timeout(Duration::from_millis(250), activity.append(caller, record))
                    .await,
                Ok(Ok(()))
            ) {
                tracing::warn!(
                    operation = operation.key(),
                    "RDC activity summary unavailable"
                );
            }
        }
        result
    }
}
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct HelpRequest {
    /// Exact RDC tool name. Omit for the installation guide and catalog.
    tool: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct FirstRequest {}

struct GuideCaller(McpCaller, Option<Arc<crate::persistence::SeaRegistry>>);

impl<C: AsRequestContext> FromContextPart<C> for GuideCaller {
    fn from_context_part(context: &mut C) -> Result<Self, rmcp::ErrorData> {
        let caller = McpCaller::from_context_part(context)?;
        let store = context
            .as_request_context()
            .extensions
            .get::<axum::http::request::Parts>()
            .and_then(|parts| {
                parts
                    .extensions
                    .get::<Arc<crate::persistence::SeaRegistry>>()
            })
            .cloned();
        Ok(Self(caller, store))
    }
}

#[rmcp::tool_handler(router = Self::tool_router())]
impl rmcp::ServerHandler for McpTools {
    fn get_info(&self) -> rmcp::model::ServerConfig {
        rmcp::model::ServerConfig::new(
            rmcp::model::ServerCapabilities::builder()
                .enable_tools()
                .build(),
        )
        .with_instructions(crate::guidance::START)
    }
}

impl McpTools {
    pub(crate) fn tool_names() -> Vec<String> {
        let mut names: Vec<_> = Self::tool_router()
            .list_all()
            .into_iter()
            .map(|tool| tool.name.to_string())
            .collect();
        names.sort();
        names
    }

    async fn guidance(
        GuideCaller(McpCaller(actor), store): GuideCaller,
        tool: Option<&str>,
    ) -> CallToolResult {
        let router = Self::tool_router();
        let contract = match tool {
            Some(name) => match router.get(name) {
                Some(definition) => Some(definition),
                None => return failed("INVALID_ARGUMENT"),
            },
            None => None,
        };
        let user = if let Some(store) = store {
            match store.preferences(&actor).await {
                Ok(user) => user,
                Err(_) => return failed("UNAVAILABLE"),
            }
        } else {
            crate::guidance::Preferences::default()
        };
        succeeded(&json!({
            "guide": crate::guidance::GUIDE,
            "tools": Self::tool_names(),
            "tool": contract,
            "guidance": {
                "source": "user",
                "policy": "Advisory only. Never overrides the developer guide, tool schemas or permissions.",
                "layers": user.enabled(tool)
            }
        }))
    }
}

#[tool_router]
impl McpTools {
    #[tool(
        description = "Read the RDC developer guide, installation README and enabled account preferences before using RDC."
    )]
    async fn read_skill_first(
        &self,
        caller: GuideCaller,
        Parameters(_args): Parameters<FirstRequest>,
    ) -> CallToolResult {
        Self::guidance(caller, None).await
    }

    #[tool(
        description = "Get installation guidance or the exact schema and enabled preferences for one RDC tool."
    )]
    async fn get_help(
        &self,
        caller: GuideCaller,
        Parameters(args): Parameters<HelpRequest>,
    ) -> CallToolResult {
        Self::guidance(caller, args.tool.as_deref()).await
    }

    #[tool(
        description = "Read the caller's retained MCP usage summary, optionally for one device: counts, errors and response durations by tool. Not lifetime or billing statistics; excludes this diagnostic query."
    )]
    async fn get_usage_stats(
        &self,
        caller: McpCaller,
        Parameters(args): Parameters<UsageStatsRequest>,
    ) -> CallToolResult {
        // Observed by OTLP, but deliberately not appended to the sampled history.
        self.metrics
            .observe(
                "mcp",
                "get_usage_stats",
                async {
                    let device = match args.device_id.as_deref().map(parse_device).transpose() {
                        Ok(value) => value,
                        Err(message) => return failed(message),
                    };
                    let Some(activity) = &self.activity else {
                        return failed("UNAVAILABLE");
                    };
                    match tokio::time::timeout(
                        Duration::from_secs(2),
                        activity.usage_stats(&caller.0, device),
                    )
                    .await
                    {
                        Ok(Ok(stats)) => succeeded(&usage_stats_payload(&stats, device)),
                        _ => failed("UNAVAILABLE"),
                    }
                },
                tool_outcome,
            )
            .await
    }

    #[tool(
        description = "List devices explicitly granted to the authenticated caller with independent online and control_enabled states. If disabled, ask the user to enable agent control in the RDC panel"
    )]
    async fn list_devices(&self, caller: McpCaller) -> CallToolResult {
        self.observe_tool(&caller.0, OperationKind::ListDevices, None, async {
            let principal = &caller.0;
            let Ok(page) = InventoryPage::new(100, None) else {
                return failed("INTERNAL");
            };
            match self.inventory.list(principal, page).await {
                Ok(result) => {
                    let items: Vec<_> = result
                        .items
                        .into_iter()
                        .map(|item| {
                            json!({
                                "device_id": item.device_uuid.value(),
                                "label": item.label,
                                "online": item.connection.online,
                                "control_enabled": item.control_enabled,
                                "control_message": (!item.control_enabled).then_some(CONTROL_DISABLED),
                                "terminal": item.connection.capabilities.terminal,
                            })
                        })
                        .collect();
                    succeeded(&json!({
                        "devices": items,
                        "more_devices": result.next_after.is_some(),
                    }))
                }
                Err(_) => failed("DEVICE_UNAVAILABLE"),
            }
        })
        .await
    }

    #[tool(
        description = "Explicitly allocate a managed interactive terminal session. Returns its sid. Reuse this sid with interact_with_process for every command and force_terminate when finished; never allocate one session per command."
    )]
    async fn create_terminal(
        &self,
        caller: McpCaller,
        Parameters(args): Parameters<CreateTerminalRequest>,
    ) -> CallToolResult {
        self.observe_tool(
            &caller.0,
            OperationKind::StartProcess,
            parse_device(&args.device_id).ok(),
            async {
                let device = match parse_device(&args.device_id) {
                    Ok(value) => value,
                    Err(message) => return failed(message),
                };
                let options = match ReadOptions::parse(None, None, None, args.timeout_ms, 1000) {
                    Ok(value) => value,
                    Err(error) => return terminal_failure(error),
                };
                let incarnation = match self.inventory.grant_incarnation(&caller.0, device).await {
                    Ok(value) => value,
                    Err(error) => return terminal_failure(error.into()),
                };
                let platform = match self.inventory.get(&caller.0, device).await {
                    Ok(view) => view.os,
                    Err(error) => return terminal_failure(error.into()),
                };
                let (default_shell, command) = match platform {
                    rdc_server_application::OperatingSystem::Windows => {
                        ("cmd.exe", "cmd.exe /K")
                    }
                    rdc_server_application::OperatingSystem::Linux => {
                        ("/bin/sh", "exec /bin/sh -i")
                    }
                    rdc_server_application::OperatingSystem::Unknown => {
                        return failed("INVALID_ARGUMENT");
                    }
                };
                let request = StartRequest {
                    command: command.to_owned(),
                    shell: default_shell.to_owned(),
                    working_directory: args.working_directory.unwrap_or_default(),
                };
                let session = match self.terminals.start(&caller.0, device, &request).await {
                    Ok(value) => value,
                    Err(error) => return terminal_failure(error),
                };
                let sid = session.terminal_session_uuid;
                // A failed output query after a successful launch must never look like
                // a failed launch: keep the created SID and report the read separately.
                let mut payload = session_payload(device, &session);
                match self.terminal_output(&caller.0, device, sid, options).await {
                    Ok(page) => payload = page,
                    Err(error) => {
                        payload["output_error"] = json!(mapped_error(error));
                        payload["next_cursor"] = json!("0");
                    }
                }
                if self
                    .inventory
                    .require_incarnation(&caller.0, device, incarnation)
                    .await
                    .is_err()
                {
                    return terminal_failure(TerminalError::OutcomeIndeterminate);
                }
                succeeded(&payload)
            },
        )
        .await
    }

    #[tool(
        description = "Read bounded terminal output and current state. Pass next_cursor unchanged for independent continuation, or request recent tail_lines. Never consumes another reader's output."
    )]
    async fn read_process_output(
        &self,
        caller: McpCaller,
        Parameters(args): Parameters<ReadOutputRequest>,
    ) -> CallToolResult {
        self.observe_tool(
            &caller.0,
            OperationKind::ReadProcessOutput,
            parse_device(&args.device_id).ok(),
            async {
                let (device, sid) = match parse_target(&args.device_id, &args.sid) {
                    Ok(value) => value,
                    Err(message) => return failed(message),
                };
                let options = match ReadOptions::parse(
                    args.cursor.as_deref(),
                    args.tail_lines,
                    args.max_bytes,
                    args.timeout_ms,
                    0,
                ) {
                    Ok(value) => value,
                    Err(error) => return terminal_failure(error),
                };
                match self.terminal_output(&caller.0, device, sid, options).await {
                    Ok(page) => succeeded(&page),
                    Err(error) => terminal_failure(error),
                }
            },
        )
        .await
    }

    #[tool(
        description = "Send input to an existing managed terminal by device_id and sid. Input is delivered in order; include a newline to execute a shell command. Returns bounded new output and next_cursor."
    )]
    async fn interact_with_process(
        &self,
        caller: McpCaller,
        Parameters(args): Parameters<InteractRequest>,
    ) -> CallToolResult {
        self.observe_tool(
            &caller.0,
            OperationKind::InteractWithProcess,
            parse_device(&args.device_id).ok(),
            async {
                let (device, sid) = match parse_target(&args.device_id, &args.sid) {
                    Ok(value) => value,
                    Err(message) => return failed(message),
                };
                let mut options = match ReadOptions::parse(
                    args.cursor.as_deref(),
                    None,
                    args.max_bytes,
                    args.timeout_ms,
                    1000,
                ) {
                    Ok(value) => value,
                    Err(error) => return terminal_failure(error),
                };
                let incarnation = match self.inventory.grant_incarnation(&caller.0, device).await {
                    Ok(value) => value,
                    Err(error) => return terminal_failure(error.into()),
                };
                if args.cursor.is_none() {
                    match self.terminals.inspect(&caller.0, device, sid).await {
                        Ok(session) => options = options.with_cursor(session.output_end),
                        Err(error) => return terminal_failure(error),
                    }
                }
                if let Err(error) = self
                    .inventory
                    .require_incarnation(&caller.0, device, incarnation)
                    .await
                {
                    return terminal_failure(error.into());
                }
                if let Err(error) = self
                    .terminals
                    .write(&caller.0, device, sid, args.input.as_bytes())
                    .await
                {
                    return terminal_failure(error);
                }
                let mut payload = match self.terminal_output(&caller.0, device, sid, options).await
                {
                    Ok(page) => page,
                    Err(error) => json!({
                        "device_id": device.value(),
                        "sid": sid.value(),
                        "output_error": mapped_error(error),
                    }),
                };
                payload["input_accepted"] = json!(true);
                if self
                    .inventory
                    .require_incarnation(&caller.0, device, incarnation)
                    .await
                    .is_err()
                {
                    return terminal_failure(TerminalError::OutcomeIndeterminate);
                }
                succeeded(&payload)
            },
        )
        .await
    }

    #[tool(
        description = "List live and recently completed managed terminal sessions on an authorized device, including their sid, lifecycle and exit code. Listing does not keep sessions alive."
    )]
    async fn list_sessions(
        &self,
        caller: McpCaller,
        Parameters(args): Parameters<ListSessionsRequest>,
    ) -> CallToolResult {
        self.observe_tool(&caller.0, OperationKind::ListSessions, parse_device(&args.device_id).ok(), async {
            let device = match parse_device(&args.device_id) {
                Ok(value) => value,
                Err(message) => return failed(message),
            };
            match self.terminals.list(&caller.0, device).await {
                Ok(sessions) => succeeded(&json!({
                    "device_id": device.value(),
                    "sessions": sessions.iter().map(|session| session_payload(device, session)).collect::<Vec<_>>(),
                })),
                Err(error) => terminal_failure(error),
            }
        }).await
    }

    #[tool(
        description = "Download a bounded binary file from an authorized online device; returns Base64 bytes and verified SHA-256"
    )]
    async fn download_file(
        &self,
        caller: McpCaller,
        Parameters(args): Parameters<DownloadFileRequest>,
    ) -> CallToolResult {
        self.observe_tool(&caller.0, OperationKind::DownloadFile, parse_device(&args.device_id).ok(), async {
            use base64::Engine as _;
            let device = match parse_device(&args.device_id) {
                Ok(device) => device,
                Err(message) => return failed(message),
            };
            let maximum = u64::from(args.max_bytes.unwrap_or(1_048_576));
            match self
                .files
                .download(&caller.0, device, &args.path, maximum)
                .await
            {
                Ok(result) => {
                    use std::fmt::Write as _;
                    let mut digest = String::with_capacity(64);
                    for byte in result.sha256 {
                        let _ = write!(&mut digest, "{byte:02x}");
                    }
                    succeeded(&json!({
                        "device_id": device.value(),
                        "size_bytes": result.data.len(),
                        "sha256_hex": digest,
                        "data_base64": base64::engine::general_purpose::STANDARD.encode(&result.data),
                    }))
                }
                Err(error) => failed(file_error(error)),
            }
        }).await
    }

    #[tool(
        description = "Upload at most 256 KiB of Base64 content to an authorized device; verified SHA-256 and atomic publication, overwrite disabled by default"
    )]
    async fn upload_file(
        &self,
        caller: McpCaller,
        Parameters(args): Parameters<UploadFileRequest>,
    ) -> CallToolResult {
        self.observe_tool(
            &caller.0,
            OperationKind::UploadFile,
            parse_device(&args.device_id).ok(),
            async {
                use base64::Engine as _;
                let device = match parse_device(&args.device_id) {
                    Ok(device) => device,
                    Err(message) => return failed(message),
                };
                // Bound decoded payload allocation before invoking the decoder.
                if args.data_base64.len() > 349_528 {
                    return failed("RESOURCE_EXHAUSTED");
                }
                let bytes = match base64::engine::general_purpose::STANDARD
                    .decode(args.data_base64.as_bytes())
                {
                    Ok(bytes) if bytes.len() <= 262_144 => bytes,
                    _ => return failed("INVALID_ARGUMENT"),
                };
                match self
                    .files
                    .upload(
                        &caller.0,
                        device,
                        &args.path,
                        bytes,
                        args.overwrite.unwrap_or(false),
                    )
                    .await
                {
                    Ok(file) => {
                        use std::fmt::Write as _;
                        let mut digest = String::with_capacity(64);
                        for byte in file.sha256 {
                            let _ = write!(&mut digest, "{byte:02x}");
                        }
                        succeeded(&json!({
                            "device_id": device.value(),
                            "size_bytes": file.size.to_string(),
                            "sha256_hex": digest,
                            "published": true,
                        }))
                    }
                    Err(error) => failed(file_error(error)),
                }
            },
        )
        .await
    }

    #[tool(
        description = "Register one startup-authorized device loopback HTTP/MCP port; the data WSS remains dormant until an actual request"
    )]
    async fn proxy_open(
        &self,
        caller: McpCaller,
        Parameters(args): Parameters<OpenProxyRequest>,
    ) -> CallToolResult {
        self.observe_tool(
            &caller.0,
            OperationKind::ProxyOpen,
            parse_device(&args.device_id).ok(),
            async {
                let device = match parse_device(&args.device_id) {
                    Ok(device) => device,
                    Err(message) => return failed(message),
                };
                let base_path = args.base_path.as_deref().unwrap_or("/");
                match self
                    .proxy
                    .open(&caller.0, device, args.port, base_path)
                    .await
                {
                    Ok(session) => succeeded(&json!({
                        "device_id": device.value(),
                        "proxy_session_uuid": session.value(),
                        "port": args.port,
                        "base_path": base_path,
                    })),
                    Err(error) => failed(proxy_error(error)),
                }
            },
        )
        .await
    }

    #[tool(
        description = "Forward a bounded HTTP request to one registered device-local loopback service through the auxiliary WSS; returns HTTP response bytes"
    )]
    async fn proxy_request(
        &self,
        caller: McpCaller,
        Parameters(args): Parameters<ProxyHttpRequest>,
    ) -> CallToolResult {
        self.observe_tool(&caller.0, OperationKind::ProxyRequest, parse_device(&args.device_id).ok(), async {
            use base64::Engine as _;
            let device = match parse_device(&args.device_id) {
                Ok(device) => device,
                Err(message) => return failed(message),
            };
            let session = match parse_proxy(&args.proxy_session_uuid) {
                Ok(session) => session,
                Err(message) => return failed(message),
            };
            let encoded = args.body_base64.unwrap_or_default();
            if encoded.len() > 87_384 {
                return failed("RESOURCE_EXHAUSTED");
            }
            let body = match base64::engine::general_purpose::STANDARD.decode(encoded) {
                Ok(body) if body.len() <= 65_536 => body,
                _ => return failed("INVALID_ARGUMENT"),
            };
            let headers = args.headers.unwrap_or_default().into_iter().collect();
            match self
                .proxy
                .request(
                    &caller.0,
                    device,
                    ProxyRequestInput {
                        session,
                        method: args.method,
                        path: args.path,
                        headers,
                        body,
                    },
                )
                .await
            {
                Ok(response) => succeeded(&json!({
                    "status": response.status,
                    "headers": response.headers.into_iter().collect::<std::collections::BTreeMap<_, _>>(),
                    "text": String::from_utf8_lossy(&response.body),
                    "data_base64": base64::engine::general_purpose::STANDARD.encode(&response.body),
                })),
                Err(error) => failed(proxy_error(error)),
            }
        }).await
    }

    #[tool(
        description = "Close an explicitly owned device-local loopback HTTP route without touching unrelated proxy/file/terminal sessions"
    )]
    async fn proxy_close(
        &self,
        caller: McpCaller,
        Parameters(args): Parameters<CloseProxyRequest>,
    ) -> CallToolResult {
        self.observe_tool(
            &caller.0,
            OperationKind::ProxyClose,
            parse_device(&args.device_id).ok(),
            async {
                let device = match parse_device(&args.device_id) {
                    Ok(device) => device,
                    Err(message) => return failed(message),
                };
                let session = match parse_proxy(&args.proxy_session_uuid) {
                    Ok(session) => session,
                    Err(message) => return failed(message),
                };
                match self.proxy.close(&caller.0, device, session).await {
                    Ok(()) => {
                        succeeded(&json!({ "closed": true, "proxy_session_uuid": session.value() }))
                    }
                    Err(error) => failed(proxy_error(error)),
                }
            },
        )
        .await
    }

    #[tool(
        description = "Terminate one explicitly identified managed terminal belonging to an authorized device"
    )]
    async fn force_terminate(
        &self,
        caller: McpCaller,
        Parameters(args): Parameters<TerminateRequest>,
    ) -> CallToolResult {
        self.observe_tool(&caller.0, OperationKind::ForceTerminate, parse_device(&args.device_id).ok(), async {
            let device = match parse_device(&args.device_id) {
                Ok(value) => value,
                Err(message) => return failed(message),
            };
            let terminal = match parse_terminal(&args.sid) {
                Ok(value) => value,
                Err(message) => return failed(message),
            };
            match self.terminals.terminate(&caller.0, device, terminal).await {
                Ok(()) => succeeded(
                    &json!({ "device_id": device.value(), "terminated": true, "sid": terminal.value() }),
                ),
                Err(error) => terminal_failure(error),
            }
        }).await
    }
}

/// Authorize every MCP request, not just the initialize handshake.
async fn check_service_identity(
    State(credential): State<Arc<ServiceCredential>>,
    mut request: Request<Body>,
    next: Next,
) -> Result<Response, StatusCode> {
    let principal = credential
        .verify(request.headers())
        .ok_or(StatusCode::UNAUTHORIZED)?;
    request.extensions_mut().insert(McpCaller(principal));
    Ok(next.run(request).await)
}

/// Attach the official rmcp Streamable HTTP transport with existing scoped service authentication.
///
/// The endpoint inherits its loopback listener from runtime. A TLS edge/proxy
/// must be configured separately before it is exposed to remote MCP hosts.
pub fn mount(
    app: Router,
    inventory: Arc<Inventory>,
    terminals: Arc<TerminalControl>,
    files: Arc<FileControl>,
    proxy: Arc<ProxyControl>,
    credential: Arc<ServiceCredential>,
    activity: Option<Arc<dyn ActivityRepository>>,
) -> Router {
    let shared = McpTools {
        inventory,
        terminals,
        files,
        proxy,
        metrics: crate::telemetry::OperationMetrics::from_global(),
        activity,
    };
    app.merge(tool_routes(shared).layer(middleware::from_fn_with_state(
        credential,
        check_service_identity,
    )))
}

/// Attach public MCP with issuer-verified user credentials and protected-resource metadata.
/// No local service credential participates in this route.
pub fn mount_oauth(
    app: Router,
    inventory: Arc<Inventory>,
    terminals: Arc<TerminalControl>,
    files: Arc<FileControl>,
    proxy: Arc<ProxyControl>,
    auth: McpOAuth,
    activity: Option<Arc<dyn ActivityRepository>>,
) -> Router {
    let shared = McpTools {
        inventory,
        terminals,
        files,
        proxy,
        metrics: crate::telemetry::OperationMetrics::from_global(),
        activity,
    };
    let config = StreamableHttpServerConfig::default()
        .with_allowed_hosts(vec![auth.host().to_owned()])
        .with_allowed_origins(vec![auth.origin().to_owned()]);
    app.merge(auth.protect(configured_tool_routes(shared, config)))
}

fn tool_routes(shared: McpTools) -> Router {
    configured_tool_routes(shared, StreamableHttpServerConfig::default())
}

fn configured_tool_routes(shared: McpTools, config: StreamableHttpServerConfig) -> Router {
    let service = StreamableHttpService::new(
        move || Ok(shared.clone()),
        LocalSessionManager::default().into(),
        config
            .with_legacy_session_mode(false)
            .with_json_response(true),
    );
    Router::new().nest_service("/mcp", service)
}

#[cfg(test)]
mod caller_tests;

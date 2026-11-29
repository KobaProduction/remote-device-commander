//! Minimal authenticated MCP tool surface backed by the real device transport.
//! No server-local shell execution and no service-principal bypass.
mod oauth;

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
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct StartProcessRequest {
    /// UUID of an enrolled device, explicitly selected.
    device_uuid: String,
    /// Command to run on that device under its client process privileges.
    command: String,
    /// Optional shell program; omit to use the device default.
    shell: Option<String>,
    /// Optional device-local working directory.
    working_directory: Option<String>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ReadOutputRequest {
    /// UUID of the device that owns the terminal.
    device_uuid: String,
    /// Explicit UUID returned by `start_process`.
    terminal_session_uuid: String,
    /// Absolute byte position of the next requested output (default 0).
    cursor: Option<String>,
    /// Maximum number of bytes in the response, 1 to 8192.
    max_bytes: Option<u32>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct TerminateRequest {
    /// UUID of the device that owns the terminal.
    device_uuid: String,
    /// Explicit managed terminal UUID, not an OS PID.
    terminal_session_uuid: String,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct DownloadFileRequest {
    /// Enrolled device UUID with a current file-capable WSS connection.
    device_uuid: String,
    /// File path under the operator-configured device root.
    path: String,
    /// Maximum permitted complete result size in bytes, 1–1048576.
    max_bytes: Option<u32>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct OpenProxyRequest {
    /// An explicitly selected authorized device UUID.
    device_uuid: String,
    /// Local HTTP port on the RDC Client device.
    port: u16,
    /// Optional local origin path prefix; defaults to /.
    base_path: Option<String>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ProxyHttpRequest {
    /// An enrolled device with local proxy enabled at startup.
    device_uuid: String,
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
    device_uuid: String,
    proxy_session_uuid: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct UploadFileRequest {
    /// Explicit enrolled device UUID with a current file-capable WSS connection.
    device_uuid: String,
    /// File path relative to the operator-configured device root.
    path: String,
    /// Base64 representation of at most 256 KiB of file content.
    data_base64: String,
    /// Defaults false to reject accidental replacement of an existing file.
    overwrite: Option<bool>,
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
}

fn parse_device(value: &str) -> Result<DeviceUuid, String> {
    let uuid = Uuid::parse_str(value).map_err(|_| "INVALID_ARGUMENT".to_owned())?;
    DeviceUuid::new(uuid).map_err(|_| "INVALID_ARGUMENT".to_owned())
}
fn parse_terminal(value: &str) -> Result<TerminalSessionUuid, String> {
    let uuid = Uuid::parse_str(value).map_err(|_| "INVALID_ARGUMENT".to_owned())?;
    TerminalSessionUuid::new(uuid).map_err(|_| "INVALID_ARGUMENT".to_owned())
}
fn mapped_error(error: TerminalError) -> &'static str {
    match error {
        TerminalError::InvalidInput => "INVALID_ARGUMENT",
        TerminalError::NotFound => "NOT_FOUND",
        TerminalError::DeviceUnavailable => "DEVICE_UNAVAILABLE",
        TerminalError::CapabilityDisabled => "CAPABILITY_DISABLED",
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
        FileError::IntegrityMismatch => "INTEGRITY_MISMATCH",
        FileError::Unavailable => "UNAVAILABLE",
    }
}
fn failed(message: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message.into())])
}
fn succeeded(value: &serde_json::Value) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(value.to_string())])
}

#[tool_router(server_handler)]
impl McpTools {
    #[tool(
        description = "List devices explicitly granted to the authenticated caller and their online terminal capability"
    )]
    async fn list_devices(&self, caller: McpCaller) -> CallToolResult {
        let principal = caller.0;
        let Ok(page) = InventoryPage::new(100, None) else {
            return failed("INTERNAL");
        };
        match self.inventory.list(&principal, page).await {
            Ok(result) => {
                let items: Vec<_> = result
                    .items
                    .into_iter()
                    .map(|item| {
                        json!({
                            "device_uuid": item.device_uuid.value(),
                            "label": item.label,
                            "online": item.connection.online,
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
    }

    #[tool(
        description = "Start a new managed terminal command on an authorized connected device; returns the terminal session UUID"
    )]
    async fn start_process(
        &self,
        caller: McpCaller,
        Parameters(args): Parameters<StartProcessRequest>,
    ) -> CallToolResult {
        let device = match parse_device(&args.device_uuid) {
            Ok(value) => value,
            Err(message) => return failed(message),
        };
        let request = StartRequest {
            command: args.command,
            shell: args.shell.unwrap_or_default(),
            working_directory: args.working_directory.unwrap_or_default(),
        };
        match self.terminals.start(&caller.0, device, &request).await {
            Ok(session) => succeeded(&json!({
                "device_uuid": device.value(),
                "terminal_session_uuid": session.terminal_session_uuid.value(),
                "os_pid": session.os_pid.to_string(),
                "state": format!("{:?}", session.state).to_ascii_lowercase(),
                "retained_base": session.retained_base.to_string(),
                "output_end": session.output_end.to_string(),
                "exit_code": session.exit_code,
            })),
            Err(error) => failed(mapped_error(error)),
        }
    }

    #[tool(
        description = "Read bytes from a managed terminal at an absolute cursor; returns text, lossless base64, and next cursor"
    )]
    async fn read_process_output(
        &self,
        caller: McpCaller,
        Parameters(args): Parameters<ReadOutputRequest>,
    ) -> CallToolResult {
        use base64::Engine as _;
        let device = match parse_device(&args.device_uuid) {
            Ok(value) => value,
            Err(message) => return failed(message),
        };
        let terminal = match parse_terminal(&args.terminal_session_uuid) {
            Ok(value) => value,
            Err(message) => return failed(message),
        };
        let Ok(cursor) = args.cursor.as_deref().unwrap_or("0").parse::<u64>() else {
            return failed("INVALID_ARGUMENT");
        };
        let limit = args.max_bytes.unwrap_or(4096);
        match self
            .terminals
            .read(&caller.0, device, terminal, cursor, limit)
            .await
        {
            Ok(output) => {
                let next_cursor = output.offset.saturating_add(output.data.len() as u64);
                succeeded(&json!({
                    "terminal_session_uuid": terminal.value(),
                    "offset": output.offset.to_string(),
                    "next_cursor": next_cursor.to_string(),
                    "retained_base": output.retained_base.to_string(),
                    "output_end": output.output_end.to_string(),
                    "text": String::from_utf8_lossy(&output.data),
                    "data_base64": base64::engine::general_purpose::STANDARD.encode(&output.data),
                }))
            }
            Err(error) => failed(mapped_error(error)),
        }
    }

    #[tool(
        description = "Download a bounded binary file from an authorized online device; returns Base64 bytes and verified SHA-256"
    )]
    async fn download_file(
        &self,
        caller: McpCaller,
        Parameters(args): Parameters<DownloadFileRequest>,
    ) -> CallToolResult {
        use base64::Engine as _;
        let device = match parse_device(&args.device_uuid) {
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
                    "device_uuid": device.value(),
                    "size_bytes": result.data.len(),
                    "sha256_hex": digest,
                    "data_base64": base64::engine::general_purpose::STANDARD.encode(&result.data),
                }))
            }
            Err(error) => failed(file_error(error)),
        }
    }

    #[tool(
        description = "Upload at most 256 KiB of Base64 content to an authorized device; verified SHA-256 and atomic publication, overwrite disabled by default"
    )]
    async fn upload_file(
        &self,
        caller: McpCaller,
        Parameters(args): Parameters<UploadFileRequest>,
    ) -> CallToolResult {
        use base64::Engine as _;
        let device = match parse_device(&args.device_uuid) {
            Ok(device) => device,
            Err(message) => return failed(message),
        };
        // Bound decoded payload allocation before invoking the decoder.
        if args.data_base64.len() > 349_528 {
            return failed("RESOURCE_EXHAUSTED");
        }
        let bytes =
            match base64::engine::general_purpose::STANDARD.decode(args.data_base64.as_bytes()) {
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
                    "device_uuid": device.value(),
                    "size_bytes": file.size.to_string(),
                    "sha256_hex": digest,
                    "published": true,
                }))
            }
            Err(error) => failed(file_error(error)),
        }
    }

    #[tool(
        description = "Register one startup-authorized device loopback HTTP/MCP port; the data WSS remains dormant until an actual request"
    )]
    async fn proxy_open(
        &self,
        caller: McpCaller,
        Parameters(args): Parameters<OpenProxyRequest>,
    ) -> CallToolResult {
        let device = match parse_device(&args.device_uuid) {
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
                "device_uuid": device.value(),
                "proxy_session_uuid": session.value(),
                "port": args.port,
                "base_path": base_path,
            })),
            Err(error) => failed(proxy_error(error)),
        }
    }

    #[tool(
        description = "Forward a bounded HTTP request to one registered device-local loopback service through the auxiliary WSS; returns HTTP response bytes"
    )]
    async fn proxy_request(
        &self,
        caller: McpCaller,
        Parameters(args): Parameters<ProxyHttpRequest>,
    ) -> CallToolResult {
        use base64::Engine as _;
        let device = match parse_device(&args.device_uuid) {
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
    }

    #[tool(
        description = "Close an explicitly owned device-local loopback HTTP route without touching unrelated proxy/file/terminal sessions"
    )]
    async fn proxy_close(
        &self,
        caller: McpCaller,
        Parameters(args): Parameters<CloseProxyRequest>,
    ) -> CallToolResult {
        let device = match parse_device(&args.device_uuid) {
            Ok(device) => device,
            Err(message) => return failed(message),
        };
        let session = match parse_proxy(&args.proxy_session_uuid) {
            Ok(session) => session,
            Err(message) => return failed(message),
        };
        match self.proxy.close(&caller.0, device, session).await {
            Ok(()) => succeeded(&json!({ "closed": true, "proxy_session_uuid": session.value() })),
            Err(error) => failed(proxy_error(error)),
        }
    }

    #[tool(
        description = "Terminate one explicitly identified managed terminal belonging to an authorized device"
    )]
    async fn force_terminate(
        &self,
        caller: McpCaller,
        Parameters(args): Parameters<TerminateRequest>,
    ) -> CallToolResult {
        let device = match parse_device(&args.device_uuid) {
            Ok(value) => value,
            Err(message) => return failed(message),
        };
        let terminal = match parse_terminal(&args.terminal_session_uuid) {
            Ok(value) => value,
            Err(message) => return failed(message),
        };
        match self.terminals.terminate(&caller.0, device, terminal).await {
            Ok(()) => {
                succeeded(&json!({ "terminated": true, "terminal_session_uuid": terminal.value() }))
            }
            Err(error) => failed(mapped_error(error)),
        }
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
) -> Router {
    let shared = McpTools {
        inventory,
        terminals,
        files,
        proxy,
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
) -> Router {
    let shared = McpTools {
        inventory,
        terminals,
        files,
        proxy,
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

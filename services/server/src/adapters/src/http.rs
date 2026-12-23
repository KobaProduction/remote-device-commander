//! Management HTTP handlers and their single-source `OpenAPI` contract.
use crate::guidance::{GuidanceProfile, Preferences};
use crate::{
    browser_http::BrowserAccess,
    pairing::{ConfirmError, PairingHub, PairingPreview},
};
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{
        DefaultBodyLimit, OriginalUri, Path, Query, State,
        rejection::{PathRejection, QueryRejection},
    },
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::any,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, SecondsFormat, Utc};
use futures_util::StreamExt as _;
use rdc_server_application::{
    DeviceView, Inventory, InventoryPage, OperatingSystem, UseCaseError,
    activity::{ActivityRepository, HistoryCursor, HistoryEvent, HistoryItem, HistoryQuery},
    proxy::{GatewayRequestInput, ProxyControl, ProxyError},
    terminals::{TerminalError, TerminalQueries, TerminalSession, TerminalState},
};
use rdc_server_domain::{DeviceUuid, EnrollmentStatus, PrincipalRef};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::Arc};
use subtle::ConstantTimeEq;
use utoipa::{
    IntoParams, ToSchema,
    openapi::{
        OpenApi,
        security::{ApiKey, ApiKeyValue, HttpAuthScheme, HttpBuilder, SecurityScheme},
    },
};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

/// Explicit service authentication; no forwarded identity headers are trusted.
#[derive(Clone)]
pub struct ServiceCredential {
    token: Vec<u8>,
    principal: PrincipalRef,
}
impl ServiceCredential {
    /// Creates a service credential from separately supplied secret configuration.
    ///
    /// # Errors
    /// Rejects a secret shorter than 32 bytes or containing whitespace.
    pub fn new(token: String, principal: PrincipalRef) -> Result<Self, &'static str> {
        if token.len() < 32 || token.bytes().any(|byte| byte.is_ascii_whitespace()) {
            return Err("service credential must contain at least 32 non-whitespace bytes");
        }
        Ok(Self {
            token: token.into_bytes(),
            principal,
        })
    }
    /// Match an actual bearer token before returning a verified service principal.
    pub(crate) fn verify(&self, headers: &HeaderMap) -> Option<PrincipalRef> {
        let value = headers
            .get(axum::http::header::AUTHORIZATION)?
            .to_str()
            .ok()?
            .strip_prefix("Bearer ")?;
        if self.token.as_slice().ct_eq(value.as_bytes()).into() {
            Some(self.principal.clone())
        } else {
            None
        }
    }
}

/// Immutable HTTP dependencies; absent credentials deny every inventory call.
#[derive(Clone)]
pub struct HttpState {
    inventory: Arc<Inventory>,
    credential: Option<Arc<ServiceCredential>>,
    browser: Option<Arc<BrowserAccess>>,
    terminals: Option<Arc<TerminalQueries>>,
    proxy: Option<Arc<ProxyControl>>,
    pairing: Option<Arc<PairingHub>>,
    activity: Option<Arc<dyn ActivityRepository>>,
}
impl HttpState {
    /// Composes a real inventory application and optional explicit service identity.
    #[must_use]
    pub fn new(inventory: Arc<Inventory>, credential: Option<ServiceCredential>) -> Self {
        Self {
            inventory,
            credential: credential.map(Arc::new),
            browser: None,
            terminals: None,
            proxy: None,
            pairing: None,
            activity: None,
        }
    }
    /// Adds an authorized terminal query service; the caller identity is still verified per request.
    #[must_use]
    pub fn with_terminals(mut self, terminals: Arc<TerminalQueries>) -> Self {
        self.terminals = Some(terminals);
        self
    }

    /// Reuse the same caller authenticator for external device-loopback requests.
    #[must_use]
    pub fn with_proxy(mut self, proxy: Arc<ProxyControl>) -> Self {
        self.proxy = Some(proxy);
        self
    }
    /// Enables verified same-origin browser identity without weakening the
    /// autonomous local API Bearer path.
    #[must_use]
    pub fn with_browser(mut self, browser: Arc<BrowserAccess>) -> Self {
        self.browser = Some(browser);
        self
    }

    /// Optionally enables browser access without changing the autonomous bearer mode.
    #[must_use]
    pub fn with_optional_browser(mut self, browser: Option<Arc<BrowserAccess>>) -> Self {
        self.browser = browser;
        self
    }

    /// Enables the shared persistent-registry pairing and unlink use cases.
    #[must_use]
    pub fn with_pairing(mut self, pairing: Option<Arc<PairingHub>>) -> Self {
        self.pairing = pairing;
        self
    }

    /// Exposes the current account's bounded activity without device payloads.
    #[must_use]
    pub fn with_activity(mut self, activity: Option<Arc<dyn ActivityRepository>>) -> Self {
        self.activity = activity;
        self
    }

    fn browser_principal(&self, headers: &HeaderMap, csrf: bool) -> Result<PrincipalRef, ApiError> {
        if headers.contains_key(axum::http::header::AUTHORIZATION) {
            return Err(ApiError::unauthenticated());
        }
        self.browser
            .as_ref()
            .ok_or_else(ApiError::unauthenticated)?
            .authenticate(headers, csrf)
            .map_err(|status| match status {
                StatusCode::FORBIDDEN => ApiError::access_denied(),
                StatusCode::SERVICE_UNAVAILABLE => ApiError::unavailable(),
                _ => ApiError::unauthenticated(),
            })
    }

    fn principal(&self, headers: &HeaderMap) -> Result<PrincipalRef, ApiError> {
        self.principal_checked(headers, false)
    }

    fn gateway_principal(&self, headers: &HeaderMap) -> Result<PrincipalRef, ApiError> {
        // A remote device's local HTTP endpoint may mutate state even on GET.
        self.principal_checked(headers, true)
    }

    fn principal_checked(&self, headers: &HeaderMap, csrf: bool) -> Result<PrincipalRef, ApiError> {
        if headers.contains_key(axum::http::header::AUTHORIZATION) {
            return self
                .credential
                .as_ref()
                .and_then(|credential| credential.verify(headers))
                .ok_or_else(ApiError::unauthenticated);
        }
        let browser = self
            .browser
            .as_ref()
            .ok_or_else(ApiError::unauthenticated)?;
        browser
            .authenticate(headers, csrf)
            .map_err(|status| match status {
                StatusCode::FORBIDDEN => ApiError::access_denied(),
                StatusCode::SERVICE_UNAVAILABLE => ApiError::unavailable(),
                _ => ApiError::unauthenticated(),
            })
    }
}

/// OS descriptor.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OsDto {
    /// Windows.
    Windows,
    /// Linux.
    Linux,
    /// Unknown.
    Unknown,
}
/// Device enrollment approval state.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EnrollmentDto {
    /// Awaiting approval.
    Pending,
    /// Approved.
    Approved,
    /// Temporarily suspended by an administrator.
    Suspended,
    /// Rejected.
    Rejected,
    /// Revoked.
    Revoked,
}
/// Current connectivity, separate from registry approval.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConnectivityDto {
    /// A current route exists.
    Online,
    /// No current execution route.
    Offline,
}
/// Descriptive platform metadata.
#[derive(Debug, Serialize, ToSchema)]
pub struct PlatformDto {
    /// Operating system family.
    pub os: OsDto,
    /// Architecture description.
    pub architecture: String,
}
/// Effective negotiated capabilities; offline devices have all false.
#[derive(Debug, Serialize, ToSchema)]
pub struct CapabilitiesDto {
    /// Terminal availability.
    pub terminal: bool,
    /// File availability.
    pub files: bool,
    /// Startup-opted-in loopback proxy availability.
    pub http_proxy: bool,
}
/// Credential-free inventory transport representation.
#[derive(Debug, Serialize, ToSchema)]
pub struct DeviceSummary {
    /// Stable enrolled identity.
    pub device_uuid: Uuid,
    /// Descriptive label.
    pub label: String,
    /// Account-specific device alias, if set.
    #[schema(required = true)]
    pub alias: Option<String>,
    /// Last authenticated client-reported version.
    #[schema(required = true)]
    pub client_version: Option<String>,
    /// Explicit release channel, unknown for older clients.
    #[schema(required = true)]
    pub release_channel: Option<String>,
    /// Descriptive platform.
    pub platform: PlatformDto,
    /// Approval status.
    pub enrollment_status: EnrollmentDto,
    /// Account permission independent of connectivity.
    pub control_enabled: bool,
    /// Current connection state.
    pub connectivity: ConnectivityDto,
    /// UTC RFC3339 observation, present even when null.
    #[schema(required = true, format = DateTime)]
    pub last_seen_at: Option<String>,
    /// Effective capability availability.
    pub capabilities: CapabilitiesDto,
    /// Lossless decimal u64, present even when null.
    #[schema(required = true, pattern = "^[0-9]+$")]
    pub connection_generation: Option<String>,
}
impl TryFrom<DeviceView> for DeviceSummary {
    type Error = ApiError;
    fn try_from(view: DeviceView) -> Result<Self, Self::Error> {
        let last_seen_at = view
            .connection
            .last_seen_unix_ms
            .map(|ms| {
                i64::try_from(ms)
                    .ok()
                    .and_then(DateTime::<Utc>::from_timestamp_millis)
                    .map(|date| date.to_rfc3339_opts(SecondsFormat::Millis, true))
                    .ok_or_else(ApiError::unavailable)
            })
            .transpose()?;
        Ok(Self {
            device_uuid: view.device_uuid.value(),
            label: view.alias.clone().unwrap_or(view.label),
            alias: view.alias,
            client_version: view.client_version,
            release_channel: view.release_channel,
            platform: PlatformDto {
                os: match view.os {
                    OperatingSystem::Windows => OsDto::Windows,
                    OperatingSystem::Linux => OsDto::Linux,
                    OperatingSystem::Unknown => OsDto::Unknown,
                },
                architecture: view.architecture,
            },
            enrollment_status: match view.enrollment_status {
                EnrollmentStatus::Pending => EnrollmentDto::Pending,
                EnrollmentStatus::Approved => EnrollmentDto::Approved,
                EnrollmentStatus::Suspended => EnrollmentDto::Suspended,
                EnrollmentStatus::Rejected => EnrollmentDto::Rejected,
                EnrollmentStatus::Revoked => EnrollmentDto::Revoked,
            },
            control_enabled: view.control_enabled,
            connectivity: if view.connection.online {
                ConnectivityDto::Online
            } else {
                ConnectivityDto::Offline
            },
            last_seen_at,
            connection_generation: view.connection.generation.map(|g| g.to_string()),
            capabilities: CapabilitiesDto {
                terminal: view.connection.capabilities.terminal,
                files: view.connection.capabilities.files,
                http_proxy: view.connection.capabilities.http_proxy,
            },
        })
    }
}
/// Bounded authorized inventory page.
#[derive(Debug, Serialize, ToSchema)]
pub struct DeviceList {
    /// Total current account-visible devices, independent of page size.
    pub total: String,
    /// Accessible records.
    pub items: Vec<DeviceSummary>,
    /// Opaque continuation, always present.
    #[schema(required = true)]
    pub next_cursor: Option<String>,
}
/// Stable error code; messages carry no programmatic semantics.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    /// Invalid query/UUID.
    InvalidArgument,
    /// Missing or invalid authentication.
    Unauthenticated,
    /// Authenticated browser request failed CSRF/Origin validation.
    AccessDenied,
    /// Missing or inaccessible resource.
    NotFound,
    /// Infrastructure unavailable.
    DeviceUnavailable,
    /// The live device did not negotiate terminal access.
    CapabilityDisabled,
    /// A dispatched request may have reached the device without a final result.
    OutcomeIndeterminate,
    /// A pairing or identity conflicts with existing state.
    OperationConflict,
}
/// Safe retry guidance.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RetryDto {
    /// Do not repeat.
    Never,
    /// A read may be retried.
    SafeRead,
}
/// Bounded machine-readable boundary details.
#[derive(Debug, Serialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ErrorDetails {
    /// Invalid boundary parameter.
    InvalidParameter {
        /// Stable parameter name, never caller input.
        parameter: String,
    },
}
/// Uniform non-secret API failure.
#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorEnvelope {
    /// Stable category.
    pub code: ErrorCode,
    /// Display-only text.
    pub message: String,
    /// Server-generated request correlation.
    pub request_id: Uuid,
    /// Retry disposition.
    pub retry: RetryDto,
    /// Bounded typed details, present even when null.
    #[schema(required = true)]
    pub details: Option<ErrorDetails>,
}
/// HTTP-adapter error with stable serialization.
#[derive(Debug)]
pub struct ApiError(StatusCode, ErrorEnvelope);
impl ApiError {
    fn new(status: StatusCode, code: ErrorCode, message: &str, retry: RetryDto) -> Self {
        Self(
            status,
            ErrorEnvelope {
                code,
                message: message.into(),
                request_id: Uuid::new_v4(),
                retry,
                details: None,
            },
        )
    }
    fn invalid() -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::InvalidArgument,
            "Invalid request parameters",
            RetryDto::Never,
        )
    }
    fn unauthenticated() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthenticated,
            "Authentication required",
            RetryDto::Never,
        )
    }
    fn access_denied() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            ErrorCode::AccessDenied,
            "Request verification failed",
            RetryDto::Never,
        )
    }
    fn unavailable() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::DeviceUnavailable,
            "Service temporarily unavailable",
            RetryDto::SafeRead,
        )
    }
}
impl From<UseCaseError> for ApiError {
    fn from(error: UseCaseError) -> Self {
        match error {
            UseCaseError::InvalidInput => Self::invalid(),
            UseCaseError::NotFound => Self::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                "Resource not found",
                RetryDto::Never,
            ),
            UseCaseError::Unavailable => Self::unavailable(),
        }
    }
}
impl From<TerminalError> for ApiError {
    fn from(error: TerminalError) -> Self {
        match error {
            TerminalError::NotFound | TerminalError::SessionNotFound => Self::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                "Resource not found",
                RetryDto::Never,
            ),
            TerminalError::CapabilityDisabled => Self::new(
                StatusCode::CONFLICT,
                ErrorCode::CapabilityDisabled,
                "Terminal capability unavailable",
                RetryDto::Never,
            ),
            TerminalError::OutcomeIndeterminate => Self::new(
                StatusCode::CONFLICT,
                ErrorCode::OutcomeIndeterminate,
                "Device result cannot be established",
                RetryDto::Never,
            ),
            TerminalError::InvalidInput
            | TerminalError::CursorGap { .. }
            | TerminalError::OperationConflict => Self::invalid(),
            TerminalError::DeviceUnavailable
            | TerminalError::ResourceExhausted
            | TerminalError::Unavailable => Self::unavailable(),
        }
    }
}
/// Gateway shares HTTP management authentication and masked device errors.
impl From<ProxyError> for ApiError {
    fn from(error: ProxyError) -> Self {
        match error {
            ProxyError::InvalidInput => Self::invalid(),
            ProxyError::NotFound => Self::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                "Resource not found",
                RetryDto::Never,
            ),
            ProxyError::CapabilityDisabled => Self::new(
                StatusCode::CONFLICT,
                ErrorCode::CapabilityDisabled,
                "Device proxy capability unavailable",
                RetryDto::Never,
            ),
            ProxyError::ResourceExhausted => Self::new(
                StatusCode::TOO_MANY_REQUESTS,
                ErrorCode::DeviceUnavailable,
                "Proxy request capacity reached",
                RetryDto::Never,
            ),
            ProxyError::OutcomeIndeterminate => Self::new(
                StatusCode::CONFLICT,
                ErrorCode::OutcomeIndeterminate,
                "Remote HTTP request outcome is indeterminate",
                RetryDto::Never,
            ),
            ProxyError::DeviceUnavailable | ProxyError::Unavailable => Self::unavailable(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut response = (self.0, Json(self.1)).into_response();
        if response.status() == StatusCode::UNAUTHORIZED {
            response.headers_mut().insert(
                axum::http::header::WWW_AUTHENTICATE,
                axum::http::HeaderValue::from_static("Bearer"),
            );
        }
        response
    }
}
/// Validated inventory query transport shape.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct ListQuery {
    /// Requested page size, default 50.
    #[param(minimum = 1, maximum = 100, default = 50)]
    pub limit: Option<u16>,
    /// Opaque cursor from a previous response.
    pub cursor: Option<String>,
}
fn decode_cursor(cursor: Option<String>) -> Result<Option<DeviceUuid>, ApiError> {
    cursor
        .map(|cursor| {
            if cursor.len() > 64 {
                return Err(ApiError::invalid());
            }
            let bytes = URL_SAFE_NO_PAD
                .decode(cursor)
                .map_err(|_| ApiError::invalid())?;
            let uuid = Uuid::from_slice(&bytes).map_err(|_| ApiError::invalid())?;
            DeviceUuid::new(uuid).map_err(|_| ApiError::invalid())
        })
        .transpose()
}

/// Public terminal lifecycle vocabulary.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TerminalDtoState {
    /// Process is running.
    Running,
    /// Process exited.
    Exited,
    /// Process was terminated.
    Terminated,
}
/// Authenticated, lossless representation of a remote terminal.
#[derive(Debug, Serialize, ToSchema)]
pub struct TerminalSessionDto {
    /// Device-owned terminal session, never a substituted PID.
    pub terminal_session_uuid: Uuid,
    /// Decimal string to preserve full u64 precision in JavaScript.
    #[schema(pattern = "^[0-9]+$")]
    pub os_pid: String,
    /// Terminal lifecycle state.
    pub state: TerminalDtoState,
    /// Earliest retained output byte, encoded losslessly.
    #[schema(pattern = "^[0-9]+$")]
    pub retained_base: String,
    /// Exclusive end of output, encoded losslessly.
    #[schema(pattern = "^[0-9]+$")]
    pub output_end: String,
    /// Present and nullable; no exit code while running.
    #[schema(required = true)]
    pub exit_code: Option<i32>,
}
impl From<TerminalSession> for TerminalSessionDto {
    fn from(session: TerminalSession) -> Self {
        Self {
            terminal_session_uuid: session.terminal_session_uuid.value(),
            os_pid: session.os_pid.to_string(),
            state: match session.state {
                TerminalState::Running => TerminalDtoState::Running,
                TerminalState::Exited => TerminalDtoState::Exited,
                TerminalState::Terminated => TerminalDtoState::Terminated,
            },
            retained_base: session.retained_base.to_string(),
            output_end: session.output_end.to_string(),
            exit_code: session.exit_code,
        }
    }
}
/// Current authorized remote terminal inventory.
#[derive(Debug, Serialize, ToSchema)]
pub struct TerminalSessionsDto {
    /// All currently reported sessions, bounded by negotiated device capacity.
    pub items: Vec<TerminalSessionDto>,
}

#[utoipa::path(
    get,
    path = "/api/v1/devices/{device_uuid}/terminals",
    operation_id = "listTerminals",
    params(("device_uuid" = Uuid, Path, description = "Granted device UUID")),
    responses(
        (status = 200, body = TerminalSessionsDto),
        (status = 400, body = ErrorEnvelope),
        (status = 401, body = ErrorEnvelope),
        (status = 404, body = ErrorEnvelope),
        (status = 409, body = ErrorEnvelope),
        (status = 503, body = ErrorEnvelope)
    ),
    security(("serviceBearer" = []), ("browserCookie" = []))
)]
async fn list_terminals(
    State(state): State<HttpState>,
    headers: HeaderMap,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<TerminalSessionsDto>, ApiError> {
    let caller = state.principal(&headers)?;
    let Path(raw) = path.map_err(|_| ApiError::invalid())?;
    let device = raw
        .parse::<Uuid>()
        .ok()
        .and_then(|uuid| DeviceUuid::new(uuid).ok())
        .ok_or_else(ApiError::invalid)?;
    let terminal_query = state.terminals.as_ref().ok_or_else(ApiError::unavailable)?;
    let items = terminal_query
        .list(&caller, device)
        .await?
        .into_iter()
        .map(TerminalSessionDto::from)
        .collect();
    Ok(Json(TerminalSessionsDto { items }))
}

#[utoipa::path(get, path = "/api/v1/devices", operation_id = "listDevices", params(ListQuery),
    responses((status = 200, body = DeviceList), (status = 400, body = ErrorEnvelope), (status = 401, body = ErrorEnvelope), (status = 503, body = ErrorEnvelope)),
    security(("serviceBearer" = []), ("browserCookie" = [])))]
async fn list_devices(
    State(state): State<HttpState>,
    headers: HeaderMap,
    query: Result<Query<ListQuery>, QueryRejection>,
) -> Result<Json<DeviceList>, ApiError> {
    let principal = state.principal(&headers)?;
    let Query(query) = query.map_err(|_| ApiError::invalid())?;
    let page = InventoryPage::new(query.limit.unwrap_or(50), decode_cursor(query.cursor)?)?;
    let result = state.inventory.list(&principal, page).await?;
    Ok(Json(DeviceList {
        total: state.inventory.count(&principal).await?.to_string(),
        items: result
            .items
            .into_iter()
            .map(DeviceSummary::try_from)
            .collect::<Result<Vec<_>, _>>()?,
        next_cursor: result
            .next_after
            .map(|d| URL_SAFE_NO_PAD.encode(d.value().as_bytes())),
    }))
}

#[derive(Serialize, ToSchema)]
struct ActivityEntry {
    id: String,
    recorded_at: String,
    device_uuid: Option<Uuid>,
    kind: String,
    outcome: Option<String>,
    duration_ms: Option<String>,
}

impl TryFrom<HistoryItem> for ActivityEntry {
    type Error = ApiError;
    fn try_from(item: HistoryItem) -> Result<Self, Self::Error> {
        let recorded_at = DateTime::<Utc>::from_timestamp_millis(
            i64::try_from(item.recorded_unix_ms).map_err(|_| ApiError::unavailable())?,
        )
        .ok_or_else(ApiError::unavailable)?
        .to_rfc3339_opts(SecondsFormat::Millis, true);
        let (kind, outcome, duration_ms) = match item.event {
            HistoryEvent::Lifecycle(kind) => (kind.key().to_owned(), None, None),
            HistoryEvent::Operation {
                operation,
                outcome,
                duration_ms,
            } => (
                format!("mcp.{}", operation.key()),
                Some(outcome.key().to_owned()),
                Some(duration_ms.to_string()),
            ),
        };
        Ok(Self {
            id: item.id,
            recorded_at,
            device_uuid: item.device_uuid.map(DeviceUuid::value),
            kind,
            outcome,
            duration_ms,
        })
    }
}

#[derive(Serialize, ToSchema)]
struct ActivityPage {
    items: Vec<ActivityEntry>,
    total: String,
    #[schema(required = true)]
    next_cursor: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
struct ActivityQuery {
    #[param(minimum = 1, maximum = 100, default = 100)]
    limit: Option<u16>,
    cursor: Option<String>,
    device_uuid: Option<Uuid>,
}

fn history_cursor(raw: Option<String>) -> Result<Option<HistoryCursor>, ApiError> {
    raw.map(|value| {
        if value.len() > 64 {
            return Err(ApiError::invalid());
        }
        let bytes = URL_SAFE_NO_PAD
            .decode(value)
            .map_err(|_| ApiError::invalid())?;
        let bytes: [u8; 24] = bytes.try_into().map_err(|_| ApiError::invalid())?;
        let (time, id) = bytes.split_at(8);
        Ok(HistoryCursor {
            recorded_unix_ms: u64::from_be_bytes(time.try_into().map_err(|_| ApiError::invalid())?),
            id: Uuid::from_slice(id)
                .ok()
                .filter(|id| !id.is_nil())
                .ok_or_else(ApiError::invalid)?
                .to_string(),
        })
    })
    .transpose()
}

fn encode_history_cursor(cursor: &HistoryCursor) -> Result<String, ApiError> {
    let mut bytes = cursor.recorded_unix_ms.to_be_bytes().to_vec();
    let id = Uuid::parse_str(&cursor.id).map_err(|_| ApiError::unavailable())?;
    bytes.extend_from_slice(id.as_bytes());
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

#[utoipa::path(get, path = "/api/v1/activity", operation_id = "recentActivity", params(ActivityQuery),
    responses((status = 200, body = ActivityPage), (status = 400, body = ErrorEnvelope), (status = 401, body = ErrorEnvelope), (status = 503, body = ErrorEnvelope)),
    security(("browserCookie" = [])))]
async fn recent_activity(
    State(state): State<HttpState>,
    headers: HeaderMap,
    query: Result<Query<ActivityQuery>, QueryRejection>,
) -> Result<Json<ActivityPage>, ApiError> {
    let actor = state.browser_principal(&headers, false)?;
    let Query(query) = query.map_err(|_| ApiError::invalid())?;
    let device = query
        .device_uuid
        .map(DeviceUuid::new)
        .transpose()
        .map_err(|_| ApiError::invalid())?;
    let query = HistoryQuery::new(
        query.limit.unwrap_or(100),
        device,
        history_cursor(query.cursor)?,
    )?;
    let history = state.activity.as_ref().ok_or_else(ApiError::unavailable)?;
    let page = history.page(&actor, query).await?;
    let items = page
        .items
        .into_iter()
        .map(ActivityEntry::try_from)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Json(ActivityPage {
        items,
        total: page.total.to_string(),
        next_cursor: page.next.as_ref().map(encode_history_cursor).transpose()?,
    }))
}

#[utoipa::path(get, path = "/api/v1/devices/{device_uuid}", operation_id = "getDevice",
    params(("device_uuid" = Uuid, Path, description = "Stable device UUID")),
    responses((status = 200, body = DeviceSummary), (status = 400, body = ErrorEnvelope), (status = 401, body = ErrorEnvelope), (status = 404, body = ErrorEnvelope), (status = 503, body = ErrorEnvelope)),
    security(("serviceBearer" = []), ("browserCookie" = [])))]
async fn get_device(
    State(state): State<HttpState>,
    headers: HeaderMap,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<DeviceSummary>, ApiError> {
    let principal = state.principal(&headers)?;
    let Path(device_uuid) = path.map_err(|_| ApiError::invalid())?;
    let device_uuid = device_uuid
        .parse::<Uuid>()
        .ok()
        .and_then(|id| DeviceUuid::new(id).ok())
        .ok_or_else(ApiError::invalid)?;
    Ok(Json(DeviceSummary::try_from(
        state.inventory.get(&principal, device_uuid).await?,
    )?))
}

/// A credential for the target service is supplied explicitly; the Bearer
/// that authenticated the RDC caller can never be silently reused.
fn valid_target_authorization(value: &str) -> bool {
    if value.len() > 4_096 {
        return false;
    }
    if let Some(encoded) = value.strip_prefix("Basic ") {
        return !encoded.is_empty()
            && base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .is_ok_and(|decoded| decoded.contains(&b':'));
    }
    if let Some(token) = value.strip_prefix("Bearer ") {
        return !token.is_empty()
            && token
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-._~+/=".contains(&byte));
    }
    false
}

fn allowed_target_header(name: &str) -> bool {
    name.starts_with("x-")
        && !name.starts_with("x-rdc-")
        && !name.starts_with("x-forwarded-")
        && !matches!(name, "x-real-ip" | "x-original-url" | "x-rewrite-url")
}

/// RDC caller authentication and target-service authentication are separate.
/// Only explicitly nominated upstream Basic/Bearer credentials or safe custom
/// target headers may cross the device data channel.
fn gateway_request_headers(headers: &HeaderMap) -> Result<Vec<(String, String)>, ApiError> {
    let rdc_authorization = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok());
    let mut outgoing = Vec::new();
    let mut target_authorization = false;
    for (name, value) in headers {
        let field = name.as_str();
        let value = value.to_str().map_err(|_| ApiError::invalid())?;
        if field == "x-rdc-upstream-authorization" {
            if target_authorization
                || !valid_target_authorization(value)
                || rdc_authorization == Some(value)
            {
                return Err(ApiError::invalid());
            }
            target_authorization = true;
            outgoing.push(("authorization".to_owned(), value.to_owned()));
        } else if let Some(target) = field.strip_prefix("x-rdc-upstream-header-") {
            if value.len() > 4_096 || !allowed_target_header(target) {
                return Err(ApiError::invalid());
            }
            outgoing.push((target.to_owned(), value.to_owned()));
        } else if matches!(
            field,
            "accept"
                | "accept-language"
                | "content-type"
                | "mcp-session-id"
                | "mcp-protocol-version"
                | "mcp-method"
                | "mcp-name"
                | "last-event-id"
                | "cache-control"
                | "if-match"
                | "if-none-match"
                | "if-modified-since"
                | "if-unmodified-since"
                | "idempotency-key"
        ) {
            if value.len() > 4_096 {
                return Err(ApiError::invalid());
            }
            outgoing.push((field.to_owned(), value.to_owned()));
        }
    }
    Ok(outgoing)
}

/// Reflect an explicitly bounded allowlist of response headers; never allow
/// a device service to set RDC cookies, redirect an MCP caller, or inject
/// hop-by-hop HTTP framing. Device data always stays out of shared caches.
fn gateway_response_headers(headers: Vec<(String, String)>, response: &mut Response) {
    for (name, value) in headers {
        if !matches!(
            name.to_ascii_lowercase().as_str(),
            "content-type"
                | "content-encoding"
                | "mcp-session-id"
                | "etag"
                | "last-event-id"
                | "retry-after"
                | "vary"
        ) {
            continue;
        }
        if let (Ok(name), Ok(value)) = (HeaderName::try_from(name), HeaderValue::try_from(value)) {
            response.headers_mut().insert(name, value);
        }
    }
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
}

/// Resolve only the declared MCP or generic HTTP endpoint family.
/// No fallback address forms are registered or accepted.
fn gateway_target_path(
    device_uuid: &str,
    port: &str,
    uri: &axum::http::Uri,
) -> Result<String, ApiError> {
    let prefix = format!("/devices/{device_uuid}/{port}");
    let raw = uri.path();
    let mapped = if raw == format!("{prefix}/mcp") {
        "/mcp"
    } else if raw == format!("{prefix}/http") {
        "/"
    } else if let Some(tail) = raw.strip_prefix(&format!("{prefix}/http/")) {
        if tail.is_empty() || tail.starts_with('/') {
            return Err(ApiError::invalid());
        }
        return gateway_with_query(&format!("/{tail}"), uri);
    } else {
        return Err(ApiError::invalid());
    };
    gateway_with_query(mapped, uri)
}

fn gateway_with_query(path: &str, uri: &axum::http::Uri) -> Result<String, ApiError> {
    let mut result = path.to_owned();
    if let Some(query) = uri.query() {
        result.push('?');
        result.push_str(query);
    }
    if result.len() > 4096 {
        return Err(ApiError::invalid());
    }
    Ok(result)
}

/// One HTTP request into the same authorized device port used by RDC's MCP
/// proxy use case. Endpoint routing is not a second authentication system.
async fn gateway_http(
    State(state): State<HttpState>,
    headers: HeaderMap,
    path: Result<Path<HashMap<String, String>>, PathRejection>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    body: Bytes,
) -> Result<Response, ApiError> {
    let principal = state.gateway_principal(&headers)?;
    let Path(mut parameters) = path.map_err(|_| ApiError::invalid())?;
    let device_uuid = parameters
        .remove("device_uuid")
        .ok_or_else(ApiError::invalid)?;
    let raw_port = parameters.remove("port").ok_or_else(ApiError::invalid)?;
    let device = device_uuid
        .parse::<Uuid>()
        .ok()
        .and_then(|uuid| DeviceUuid::new(uuid).ok())
        .ok_or_else(ApiError::invalid)?;
    let port = raw_port
        .parse::<u16>()
        .ok()
        .filter(|port| *port > 0)
        .ok_or_else(ApiError::invalid)?;
    if !matches!(
        method,
        Method::GET
            | Method::HEAD
            | Method::POST
            | Method::PUT
            | Method::PATCH
            | Method::DELETE
            | Method::OPTIONS
    ) {
        return Err(ApiError::invalid());
    }
    let path = gateway_target_path(&device_uuid, &raw_port, &uri)?;
    let proxy = state.proxy.as_ref().ok_or_else(ApiError::unavailable)?;
    let result = proxy
        .gateway_stream(
            &principal,
            device,
            GatewayRequestInput {
                port,
                method: method.as_str().to_owned(),
                path,
                headers: gateway_request_headers(&headers)?,
                body: body.to_vec(),
            },
        )
        .await?;
    let status = StatusCode::from_u16(result.status).map_err(|_| ApiError::unavailable())?;
    let stream = futures_util::stream::unfold(result.body, |mut body| async move {
        body.next().await.map(|chunk| (chunk, body))
    })
    .map(|chunk| {
        chunk
            .map(axum::body::Bytes::from)
            .map_err(std::io::Error::other)
    });
    let mut response = (status, Body::from_stream(stream)).into_response();
    gateway_response_headers(result.headers, &mut response);
    Ok(response)
}

#[derive(Deserialize, ToSchema)]
struct PairingConfirmation {
    /// Independent one-time code displayed on the device.
    verification_code: String,
}

#[derive(Serialize, ToSchema)]
struct PairingLocator {
    pairing_uuid: Uuid,
}

fn pairing_id(path: Result<Path<String>, PathRejection>) -> Result<Uuid, ApiError> {
    let Path(value) = path.map_err(|_| ApiError::invalid())?;
    value
        .parse::<Uuid>()
        .ok()
        .filter(|id| !id.is_nil())
        .ok_or_else(ApiError::invalid)
}

fn pairing_error(error: ConfirmError) -> ApiError {
    match error {
        ConfirmError::Missing => UseCaseError::NotFound.into(),
        ConfirmError::InvalidCode => ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::InvalidArgument,
            "Incorrect verification code",
            RetryDto::Never,
        ),
        ConfirmError::RateLimited => ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::DeviceUnavailable,
            "Pairing lookup capacity reached; try again shortly",
            RetryDto::Never,
        ),
        ConfirmError::Conflict => ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::OperationConflict,
            "Device is already linked or is not released for pairing",
            RetryDto::Never,
        ),
        ConfirmError::Unavailable => ApiError::unavailable(),
    }
}

#[utoipa::path(get, path = "/api/v1/pairings/{pairing_uuid}", operation_id = "getPairing",
    params(("pairing_uuid" = Uuid, Path, description = "One-time pairing request")),
    responses((status = 200, body = PairingPreview), (status = 400, body = ErrorEnvelope), (status = 401, body = ErrorEnvelope), (status = 404, body = ErrorEnvelope), (status = 503, body = ErrorEnvelope)),
    security(("browserCookie" = [])))]
async fn get_pairing(
    State(state): State<HttpState>,
    headers: HeaderMap,
    path: Result<Path<String>, PathRejection>,
) -> Result<Response, ApiError> {
    state.browser_principal(&headers, false)?;
    let id = pairing_id(path)?;
    let hub = state.pairing.as_ref().ok_or_else(ApiError::unavailable)?;
    let preview = hub.preview(id).ok_or(UseCaseError::NotFound)?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(preview),
    )
        .into_response())
}

#[utoipa::path(post, path = "/api/v1/pairings/lookup", operation_id = "lookupPairing",
    params(("x-rdc-csrf" = String, Header)),
    request_body = PairingConfirmation,
    responses((status = 200, body = PairingLocator), (status = 400, body = ErrorEnvelope), (status = 401, body = ErrorEnvelope), (status = 403, body = ErrorEnvelope), (status = 404, body = ErrorEnvelope), (status = 429, body = ErrorEnvelope), (status = 503, body = ErrorEnvelope)),
    security(("browserCookie" = [])))]
async fn lookup_pairing(
    State(state): State<HttpState>,
    headers: HeaderMap,
    body: Result<Json<PairingConfirmation>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, ApiError> {
    state.browser_principal(&headers, true)?;
    let Json(body) = body.map_err(|_| ApiError::invalid())?;
    let hub = state.pairing.as_ref().ok_or_else(ApiError::unavailable)?;
    let pairing_uuid = hub.lookup(&body.verification_code).map_err(pairing_error)?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(PairingLocator { pairing_uuid }),
    )
        .into_response())
}

#[utoipa::path(post, path = "/api/v1/pairings/{pairing_uuid}/confirm", operation_id = "confirmPairing",
    params(("pairing_uuid" = Uuid, Path, description = "One-time pairing request"), ("x-rdc-csrf" = String, Header)),
    request_body = PairingConfirmation,
    responses((status = 204), (status = 400, body = ErrorEnvelope), (status = 401, body = ErrorEnvelope), (status = 403, body = ErrorEnvelope), (status = 404, body = ErrorEnvelope), (status = 409, body = ErrorEnvelope), (status = 503, body = ErrorEnvelope)),
    security(("browserCookie" = [])))]
async fn confirm_pairing(
    State(state): State<HttpState>,
    headers: HeaderMap,
    path: Result<Path<String>, PathRejection>,
    body: Result<Json<PairingConfirmation>, axum::extract::rejection::JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let principal = state.browser_principal(&headers, true)?;
    let id = pairing_id(path)?;
    let Json(body) = body.map_err(|_| ApiError::invalid())?;
    let hub = state.pairing.as_ref().ok_or_else(ApiError::unavailable)?;
    hub.confirm(id, &body.verification_code, principal)
        .await
        .map_err(pairing_error)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct DeviceAlias {
    alias: String,
}

#[utoipa::path(put, path = "/api/v1/devices/{device_uuid}/alias", operation_id = "setDeviceAlias",
    params(("device_uuid" = Uuid, Path), ("x-rdc-csrf" = String, Header)),
    request_body = DeviceAlias,
    responses((status = 204), (status = 400, body = ErrorEnvelope), (status = 401, body = ErrorEnvelope), (status = 403, body = ErrorEnvelope), (status = 404, body = ErrorEnvelope), (status = 503, body = ErrorEnvelope)),
    security(("browserCookie" = [])))]
async fn set_device_alias(
    State(state): State<HttpState>,
    headers: HeaderMap,
    path: Result<Path<String>, PathRejection>,
    body: Result<Json<DeviceAlias>, axum::extract::rejection::JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let principal = state.browser_principal(&headers, true)?;
    let device = DeviceUuid::new(pairing_id(path)?).map_err(|_| ApiError::invalid())?;
    let Json(body) = body.map_err(|_| ApiError::invalid())?;
    state
        .inventory
        .set_alias(&principal, device, &body.alias)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct DeviceTerminalLimit {
    /// Number of concurrently running terminal sessions, 1..=10.
    terminal_limit: u8,
}

#[utoipa::path(get, path = "/api/v1/devices/{device_uuid}/terminal-limit", operation_id = "getDeviceTerminalLimit",
    params(("device_uuid" = Uuid, Path)),
    responses((status = 200, body = DeviceTerminalLimit), (status = 401, body = ErrorEnvelope), (status = 404, body = ErrorEnvelope), (status = 503, body = ErrorEnvelope)),
    security(("browserCookie" = [])))]
async fn get_device_terminal_limit(
    State(state): State<HttpState>,
    headers: HeaderMap,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<DeviceTerminalLimit>, ApiError> {
    let principal = state.browser_principal(&headers, false)?;
    let device = DeviceUuid::new(pairing_id(path)?).map_err(|_| ApiError::invalid())?;
    let terminal_limit = state.inventory.terminal_limit(&principal, device).await?;
    Ok(Json(DeviceTerminalLimit { terminal_limit }))
}

#[utoipa::path(put, path = "/api/v1/devices/{device_uuid}/terminal-limit", operation_id = "setDeviceTerminalLimit",
    params(("device_uuid" = Uuid, Path), ("x-rdc-csrf" = String, Header)),
    request_body = DeviceTerminalLimit,
    responses((status = 204), (status = 400, body = ErrorEnvelope), (status = 401, body = ErrorEnvelope), (status = 403, body = ErrorEnvelope), (status = 404, body = ErrorEnvelope), (status = 503, body = ErrorEnvelope)),
    security(("browserCookie" = [])))]
async fn set_device_terminal_limit(
    State(state): State<HttpState>,
    headers: HeaderMap,
    path: Result<Path<String>, PathRejection>,
    body: Result<Json<DeviceTerminalLimit>, axum::extract::rejection::JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let principal = state.browser_principal(&headers, true)?;
    let device = DeviceUuid::new(pairing_id(path)?).map_err(|_| ApiError::invalid())?;
    let Json(body) = body.map_err(|_| ApiError::invalid())?;
    state
        .inventory
        .set_terminal_limit(&principal, device, body.terminal_limit)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct DeviceControl {
    enabled: bool,
}

#[utoipa::path(put, path = "/api/v1/devices/{device_uuid}/control", operation_id = "setDeviceControl",
    params(("device_uuid" = Uuid, Path), ("x-rdc-csrf" = String, Header)),
    request_body = DeviceControl,
    responses((status = 204), (status = 400, body = ErrorEnvelope), (status = 401, body = ErrorEnvelope), (status = 403, body = ErrorEnvelope), (status = 404, body = ErrorEnvelope), (status = 503, body = ErrorEnvelope)),
    security(("browserCookie" = [])))]
async fn set_device_control(
    State(state): State<HttpState>,
    headers: HeaderMap,
    path: Result<Path<String>, PathRejection>,
    body: Result<Json<DeviceControl>, axum::extract::rejection::JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let principal = state.browser_principal(&headers, true)?;
    let device = DeviceUuid::new(pairing_id(path)?).map_err(|_| ApiError::invalid())?;
    let Json(body) = body.map_err(|_| ApiError::invalid())?;
    state
        .inventory
        .set_control(&principal, device, body.enabled)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(delete, path = "/api/v1/devices/{device_uuid}", operation_id = "unlinkDevice",
    params(("device_uuid" = Uuid, Path, description = "Device to remove from this account"), ("x-rdc-csrf" = String, Header)),
    responses((status = 204), (status = 400, body = ErrorEnvelope), (status = 401, body = ErrorEnvelope), (status = 403, body = ErrorEnvelope), (status = 404, body = ErrorEnvelope), (status = 503, body = ErrorEnvelope)),
    security(("browserCookie" = [])))]
async fn unlink_device(
    State(state): State<HttpState>,
    headers: HeaderMap,
    path: Result<Path<String>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    let principal = state.browser_principal(&headers, true)?;
    let device = DeviceUuid::new(pairing_id(path)?).map_err(|_| ApiError::invalid())?;
    let hub = state.pairing.as_ref().ok_or_else(ApiError::unavailable)?;
    hub.remove_from_account(&principal, device)
        .await
        .map_err(|error| {
            if error == rdc_server_application::registry::RegistryError::NotFound {
                ApiError::from(UseCaseError::NotFound)
            } else {
                ApiError::unavailable()
            }
        })?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(delete, path = "/api/v1/devices", operation_id = "unlinkAllDevices",
    params(("x-rdc-csrf" = String, Header)),
    responses((status = 204), (status = 400, body = ErrorEnvelope), (status = 401, body = ErrorEnvelope), (status = 403, body = ErrorEnvelope), (status = 503, body = ErrorEnvelope)),
    security(("browserCookie" = [])))]
async fn unlink_all_devices(
    State(state): State<HttpState>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let principal = state.browser_principal(&headers, true)?;
    let hub = state.pairing.as_ref().ok_or_else(ApiError::unavailable)?;
    hub.remove_all_from_account(&principal)
        .await
        .map_err(|error| {
            if error == rdc_server_application::registry::RegistryError::Invalid {
                ApiError::invalid()
            } else {
                ApiError::unavailable()
            }
        })?;
    Ok(StatusCode::NO_CONTENT)
}

/// Attach durable account preferences to both cabinet and MCP requests.
pub fn with_guidance(app: Router, store: Option<Arc<crate::persistence::SeaRegistry>>) -> Router {
    match store {
        Some(store) => app.layer(axum::Extension(store)),
        None => app,
    }
}

type GuidanceStore = Option<axum::Extension<Arc<crate::persistence::SeaRegistry>>>;

fn profile(user: Preferences) -> Response {
    (
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(GuidanceProfile {
            instructions: crate::guidance::START,
            guide: crate::guidance::GUIDE,
            tools: crate::mcp::McpTools::tool_names(),
            user,
        }),
    )
        .into_response()
}

#[utoipa::path(get, path = "/api/v1/guidance", operation_id = "readGuidance",
    responses((status = 200, body = GuidanceProfile), (status = 401, body = ErrorEnvelope), (status = 503, body = ErrorEnvelope)),
    security(("browserCookie" = [])))]
async fn read_guidance(
    State(state): State<HttpState>,
    headers: HeaderMap,
    store: GuidanceStore,
) -> Result<Response, ApiError> {
    let actor = state.browser_principal(&headers, false)?;
    let axum::Extension(store) = store.ok_or_else(ApiError::unavailable)?;
    let user = store
        .preferences(&actor)
        .await
        .map_err(|_| ApiError::unavailable())?;
    Ok(profile(user))
}

#[utoipa::path(put, path = "/api/v1/guidance", operation_id = "saveGuidance",
    params(("x-rdc-csrf" = String, Header)),
    request_body = Preferences,
    responses((status = 200, body = GuidanceProfile), (status = 400, body = ErrorEnvelope), (status = 401, body = ErrorEnvelope), (status = 403, body = ErrorEnvelope), (status = 409, body = ErrorEnvelope), (status = 503, body = ErrorEnvelope)),
    security(("browserCookie" = [])))]
async fn save_guidance(
    State(state): State<HttpState>,
    headers: HeaderMap,
    store: GuidanceStore,
    body: Result<Json<Preferences>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, ApiError> {
    let actor = state.browser_principal(&headers, true)?;
    let Json(mut user) = body.map_err(|_| ApiError::invalid())?;
    if !user.valid(&crate::mcp::McpTools::tool_names()) {
        return Err(ApiError::invalid());
    }
    let axum::Extension(store) = store.ok_or_else(ApiError::unavailable)?;
    if !store
        .save_preferences(&actor, &user)
        .await
        .map_err(|_| ApiError::unavailable())?
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::OperationConflict,
            "Reload preferences before saving",
            RetryDto::Never,
        ));
    }
    user.revision += 1;
    Ok(profile(user))
}

fn management_routes() -> (Router<HttpState>, OpenApi) {
    let routes = OpenApiRouter::<HttpState>::new()
        .routes(routes!(list_devices, unlink_all_devices))
        .routes(routes!(recent_activity))
        .routes(routes!(read_guidance, save_guidance))
        .routes(routes!(get_device))
        .routes(routes!(list_terminals))
        .routes(routes!(get_pairing))
        .routes(routes!(lookup_pairing))
        .routes(routes!(confirm_pairing));
    device_management_routes(routes).split_for_parts()
}

fn device_management_routes(routes: OpenApiRouter<HttpState>) -> OpenApiRouter<HttpState> {
    routes
        .routes(routes!(unlink_device))
        .routes(routes!(set_device_control))
        .routes(routes!(set_device_alias))
        .routes(routes!(
            get_device_terminal_limit,
            set_device_terminal_limit
        ))
}

/// Builds actual handlers and derives `OpenAPI` from the same registrations.
#[must_use = "use the registered router and derived schema"]
pub fn router(state: HttpState) -> (Router, OpenApi) {
    let (router, mut api) = management_routes();
    api.info = utoipa::openapi::Info::new(
        "Remote Device Commander management API",
        env!("CARGO_PKG_VERSION"),
    );
    api.components
        .get_or_insert_with(Default::default)
        .add_security_scheme(
            "serviceBearer",
            SecurityScheme::Http(HttpBuilder::new().scheme(HttpAuthScheme::Bearer).build()),
        );
    api.components
        .get_or_insert_with(Default::default)
        .add_security_scheme(
            "browserCookie",
            SecurityScheme::ApiKey(ApiKey::Cookie(ApiKeyValue::new("__Host-rdc_session"))),
        );
    (
        router
            .route(
                "/devices/{device_uuid}/{port}/mcp",
                any(gateway_http).layer(DefaultBodyLimit::max(65_536)),
            )
            .route(
                "/devices/{device_uuid}/{port}/http",
                any(gateway_http).layer(DefaultBodyLimit::max(65_536)),
            )
            .route(
                "/devices/{device_uuid}/{port}/http/{*path}",
                any(gateway_http).layer(DefaultBodyLimit::max(65_536)),
            )
            .with_state(state),
        api,
    )
}

/// Deterministic `OpenAPI` 3.1 export requiring no running external dependencies.
///
/// # Errors
/// Returns serialization errors.
pub fn export_openapi() -> Result<String, serde_json::Error> {
    let store = Arc::new(crate::memory::MemoryStore::default());
    let inventory = Arc::new(Inventory::new(store.clone(), store.clone(), store));
    let (_, api) = router(HttpState::new(inventory, None));
    let mut json = serde_json::to_string_pretty(&api)?;
    json.push('\n');
    Ok(json)
}

#[cfg(test)]
mod browser_auth_contract_tests {
    use super::*;
    use crate::{
        browser_http::BrowserAccess, browser_sessions::BrowserSessions, live_routes::SystemClock,
        memory::MemoryStore,
    };
    use axum::http::{Request, header};
    use tower::ServiceExt;

    #[tokio::test]
    async fn cookie_inventory_is_authorized_but_gateway_get_requires_csrf()
    -> Result<(), Box<dyn std::error::Error>> {
        let sessions = Arc::new(BrowserSessions::new(Arc::new(SystemClock::default()), 4));
        let principal = PrincipalRef::new("https://identity.example".into(), "user-1".into())?;
        let created = sessions
            .create(principal, None, u64::MAX)
            .map_err(|error| format!("{error:?}"))?;
        let browser = Arc::new(BrowserAccess::new(sessions, "https://rdc.example".into()));
        let registry = Arc::new(MemoryStore::default());
        let inventory = Arc::new(Inventory::new(registry.clone(), registry.clone(), registry));
        let app = router(HttpState::new(inventory, None).with_browser(browser)).0;
        let cookie = format!("__Host-rdc_session={}", created.cookie_value);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/devices")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/devices")
                    .header(header::COOKIE, &cookie)
                    .header(header::AUTHORIZATION, "Bearer invalid")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/devices/not-a-uuid/8080/http")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/devices/not-a-uuid/8080/http")
                    .header(header::COOKIE, &cookie)
                    .header(header::ORIGIN, "https://rdc.example")
                    .header("x-rdc-csrf", created.view.csrf_token)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        Ok(())
    }
}

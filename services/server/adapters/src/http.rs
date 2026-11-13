//! Management HTTP handlers and their single-source `OpenAPI` contract.
use axum::{
    Json, Router,
    extract::{
        Path, Query, State,
        rejection::{PathRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, SecondsFormat, Utc};
use rdc_server_application::{DeviceView, Inventory, InventoryPage, OperatingSystem, UseCaseError};
use rdc_server_domain::{DeviceUuid, EnrollmentStatus, PrincipalRef};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use subtle::ConstantTimeEq;
use utoipa::{
    IntoParams, ToSchema,
    openapi::{
        OpenApi,
        security::{HttpAuthScheme, HttpBuilder, SecurityScheme},
    },
};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

/// Explicit service authentication; no forwarded identity headers are trusted.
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
    fn verify(&self, headers: &HeaderMap) -> Option<PrincipalRef> {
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
}
impl HttpState {
    /// Composes a real inventory application and optional explicit service identity.
    #[must_use]
    pub fn new(inventory: Arc<Inventory>, credential: Option<ServiceCredential>) -> Self {
        Self {
            inventory,
            credential: credential.map(Arc::new),
        }
    }
    fn principal(&self, headers: &HeaderMap) -> Result<PrincipalRef, ApiError> {
        self.credential
            .as_ref()
            .and_then(|c| c.verify(headers))
            .ok_or_else(ApiError::unauthenticated)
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
    /// Descriptive platform.
    pub platform: PlatformDto,
    /// Approval status.
    pub enrollment_status: EnrollmentDto,
    /// Current execution availability.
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
            label: view.label,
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
                EnrollmentStatus::Rejected => EnrollmentDto::Rejected,
                EnrollmentStatus::Revoked => EnrollmentDto::Revoked,
            },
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
    /// Missing or inaccessible resource.
    NotFound,
    /// Infrastructure unavailable.
    DeviceUnavailable,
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

#[utoipa::path(get, path = "/api/v1/devices", operation_id = "listDevices", params(ListQuery),
    responses((status = 200, body = DeviceList), (status = 400, body = ErrorEnvelope), (status = 401, body = ErrorEnvelope), (status = 503, body = ErrorEnvelope)),
    security(("serviceBearer" = [])))]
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

#[utoipa::path(get, path = "/api/v1/devices/{device_uuid}", operation_id = "getDevice",
    params(("device_uuid" = Uuid, Path, description = "Stable device UUID")),
    responses((status = 200, body = DeviceSummary), (status = 400, body = ErrorEnvelope), (status = 401, body = ErrorEnvelope), (status = 404, body = ErrorEnvelope), (status = 503, body = ErrorEnvelope)),
    security(("serviceBearer" = [])))]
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

/// Builds actual handlers and derives `OpenAPI` from the same registrations.
#[must_use = "use the registered router and derived schema"]
pub fn router(state: HttpState) -> (Router, OpenApi) {
    let (router, mut api) = OpenApiRouter::<HttpState>::new()
        .routes(routes!(list_devices))
        .routes(routes!(get_device))
        .split_for_parts();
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
    (router.with_state(state), api)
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

//! Authenticated device-local HTTP/MCP reverse-proxy use cases.
//! Only the enrolled device's startup-enabled loopback port can be targeted.
use crate::{Inventory, routing::ConnectionLease, terminals::CurrentTerminalRoute};
use rdc_server_domain::{DeviceUuid, PrincipalRef, route::ProxySessionUuid};
use std::{future::Future, pin::Pin, sync::Arc};

/// Stable proxy API failures, masked across device grants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyError {
    /// Invalid method, path, port or request bytes.
    InvalidInput,
    /// Unknown, inaccessible or expired proxy route/device.
    NotFound,
    /// Device control channel is no longer connected.
    DeviceUnavailable,
    /// Device has not explicitly enabled local HTTP access.
    CapabilityDisabled,
    /// Bounded route or stream quota exceeded.
    ResourceExhausted,
    /// Remote operation execution may have happened without a response.
    OutcomeIndeterminate,
    /// Local HTTP or transport is unavailable.
    Unavailable,
}
impl std::fmt::Display for ProxyError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}
impl std::error::Error for ProxyError {}

/// Explicit response values, not an opaque network response or auth token.
pub struct ProxyResponse {
    /// Origin HTTP status.
    pub status: u16,
    /// Safe proxied HTTP headers.
    pub headers: Vec<(String, String)>,
    /// Bounded response bytes (MCP JSON may require Base64 presentation).
    pub body: Vec<u8>,
}

/// Framework-independent asynchronous response body. The HTTP adapter
/// translates this port into its own Stream implementation.
pub type ProxyBodyFuture<'a> =
    Pin<Box<dyn Future<Output = Option<Result<Vec<u8>, ProxyError>>> + Send + 'a>>;

/// One owned byte producer whose drop can cancel the remote stream.
pub trait ProxyBody: Send {
    /// Yield the next body chunk; None means a successful end of response.
    fn next(&mut self) -> ProxyBodyFuture<'_>;
}

/// Response-byte port owned by the application, without transport crates.
pub type ProxyByteStream = Box<dyn ProxyBody>;

/// A ready bounded result wrapped in the same streaming interface.
pub struct SingleProxyBody(pub Option<Vec<u8>>);
impl ProxyBody for SingleProxyBody {
    fn next(&mut self) -> ProxyBodyFuture<'_> {
        Box::pin(async { self.0.take().map(Ok) })
    }
}

/// An HTTP response whose body can remain open for SSE or streamed JSON.
pub struct ProxyStreamResponse {
    /// Origin HTTP status.
    pub status: u16,
    /// Origin response headers, screened at the HTTP presentation boundary.
    pub headers: Vec<(String, String)>,
    /// Owned response stream; dropping it cancels the underlying request.
    pub body: ProxyByteStream,
}

/// Ordinary authenticated HTTP request addressed by a device UUID and
/// loopback port, not by a caller-supplied proxy session capability.
pub struct GatewayRequestInput {
    /// Device-local listening port; the client still requires startup opt-in.
    pub port: u16,
    /// HTTP method.
    pub method: String,
    /// Origin-form path and query.
    pub path: String,
    /// Explicitly permitted forwarding headers, excluding RDC credentials.
    pub headers: Vec<(String, String)>,
    /// Bounded HTTP request bytes.
    pub body: Vec<u8>,
}

/// One validated, explicitly addressed device-local HTTP request.
pub struct ProxyRequestInput {
    /// Previously authorized loopback route.
    pub session: ProxySessionUuid,
    /// HTTP method token.
    pub method: String,
    /// Origin-form path and query.
    pub path: String,
    /// Explicit local HTTP headers.
    pub headers: Vec<(String, String)>,
    /// Bounded HTTP body.
    pub body: Vec<u8>,
}

/// A bounded asynchronous proxy adapter result.
pub type ProxyFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, ProxyError>> + Send + 'a>>;

/// One authenticated local service registration and its individual requests.
pub trait ProxyPort: Send + Sync {
    /// Register a literal loopback target without dialing it yet.
    fn open<'a>(
        &'a self,
        caller: &'a PrincipalRef,
        route: ConnectionLease,
        port: u16,
        base_path: &'a str,
    ) -> ProxyFuture<'a, ProxySessionUuid>;

    /// Forward one HTTP request through the on-demand auxiliary WSS.
    fn request<'a>(
        &'a self,
        caller: &'a PrincipalRef,
        route: ConnectionLease,
        request: ProxyRequestInput,
    ) -> ProxyFuture<'a, ProxyResponse>;

    /// Start one independently addressable response stream for a public URL.
    /// The default lets deterministic adapters support the ordinary result;
    /// the live WSS adapter overrides this with streaming frames.
    fn request_stream<'a>(
        &'a self,
        caller: &'a PrincipalRef,
        route: ConnectionLease,
        request: ProxyRequestInput,
    ) -> ProxyFuture<'a, ProxyStreamResponse> {
        Box::pin(async move {
            let result = self.request(caller, route, request).await?;
            Ok(ProxyStreamResponse {
                status: result.status,
                headers: result.headers,
                body: Box::new(SingleProxyBody(Some(result.body))),
            })
        })
    }

    /// Close only the selected previously registered route.
    fn close<'a>(
        &'a self,
        caller: &'a PrincipalRef,
        route: ConnectionLease,
        session: ProxySessionUuid,
    ) -> ProxyFuture<'a, ()>;
}

fn valid_request(method: &str, path: &str, headers: usize, body: usize) -> bool {
    !method.is_empty()
        && method.len() <= 32
        && !path.is_empty()
        && path.len() <= 4096
        && path.starts_with('/')
        && !path.starts_with("//")
        && !path.contains(['\\', '\0'])
        && body <= 65_536
        && headers <= 64
}

/// Caller grants, negotiated capabilities and live device route are shared
/// with the rest of RDC. No proxy-specific access-role hierarchy is added.
pub struct ProxyControl {
    inventory: Arc<Inventory>,
    routes: Arc<dyn CurrentTerminalRoute>,
    proxy: Arc<dyn ProxyPort>,
}

impl ProxyControl {
    /// Compose application checks and selected device proxy adapter.
    #[must_use]
    pub fn new(
        inventory: Arc<Inventory>,
        routes: Arc<dyn CurrentTerminalRoute>,
        proxy: Arc<dyn ProxyPort>,
    ) -> Self {
        Self {
            inventory,
            routes,
            proxy,
        }
    }

    async fn authorized_route(
        &self,
        caller: &PrincipalRef,
        device: DeviceUuid,
    ) -> Result<ConnectionLease, ProxyError> {
        let view = self
            .inventory
            .get(caller, device)
            .await
            .map_err(|error| match error {
                crate::UseCaseError::NotFound => ProxyError::NotFound,
                _ => ProxyError::Unavailable,
            })?;
        if !view.connection.online {
            return Err(ProxyError::DeviceUnavailable);
        }
        if !view.connection.capabilities.http_proxy {
            return Err(ProxyError::CapabilityDisabled);
        }
        let lease = self
            .routes
            .current(device)
            .await
            .map_err(|_| ProxyError::Unavailable)?
            .ok_or(ProxyError::DeviceUnavailable)?;
        if lease.device_uuid != device {
            return Err(ProxyError::Unavailable);
        }
        Ok(lease)
    }

    /// Register an authorized loopback port; no device inbound listener.
    ///
    /// # Errors
    /// Rejects ungranted devices, disabled proxies and unsafe port/path.
    pub async fn open(
        &self,
        caller: &PrincipalRef,
        device: DeviceUuid,
        port: u16,
        base_path: &str,
    ) -> Result<ProxySessionUuid, ProxyError> {
        if port == 0
            || base_path.is_empty()
            || base_path.len() > 4096
            || !base_path.starts_with('/')
            || base_path.starts_with("//")
            || base_path.contains(['\\', '\0', '?', '#'])
        {
            return Err(ProxyError::InvalidInput);
        }
        let route = self.authorized_route(caller, device).await?;
        self.proxy.open(caller, route, port, base_path).await
    }

    /// Relay one explicit HTTP request; no arbitrary Internet target can enter.
    ///
    /// # Errors
    /// Rejects denied or stale device routes, bad path/method and oversized body.
    pub async fn request(
        &self,
        caller: &PrincipalRef,
        device: DeviceUuid,
        request: ProxyRequestInput,
    ) -> Result<ProxyResponse, ProxyError> {
        if !valid_request(
            &request.method,
            &request.path,
            request.headers.len(),
            request.body.len(),
        ) {
            return Err(ProxyError::InvalidInput);
        }
        let route = self.authorized_route(caller, device).await?;
        self.proxy.request(caller, route, request).await
    }

    /// Authenticate and authorize on every public gateway invocation, then
    /// route the request over the same on-demand data WSS as MCP proxy tools.
    ///
    /// # Errors
    /// Denies missing device grants, unavailable proxy capability and invalid inputs.
    pub async fn gateway(
        &self,
        caller: &PrincipalRef,
        device: DeviceUuid,
        input: GatewayRequestInput,
    ) -> Result<ProxyResponse, ProxyError> {
        if !valid_request(
            &input.method,
            &input.path,
            input.headers.len(),
            input.body.len(),
        ) {
            return Err(ProxyError::InvalidInput);
        }
        let session = self.open(caller, device, input.port, "/").await?;
        self.request(
            caller,
            device,
            ProxyRequestInput {
                session,
                method: input.method,
                path: input.path,
                headers: input.headers,
                body: input.body,
            },
        )
        .await
    }

    /// Start an HTTP response stream with the same device-level grant checks.
    ///
    /// # Errors
    /// Denies invalid input, ungranted devices, stale routes or disabled proxy.
    pub async fn gateway_stream(
        &self,
        caller: &PrincipalRef,
        device: DeviceUuid,
        input: GatewayRequestInput,
    ) -> Result<ProxyStreamResponse, ProxyError> {
        if !valid_request(
            &input.method,
            &input.path,
            input.headers.len(),
            input.body.len(),
        ) {
            return Err(ProxyError::InvalidInput);
        }
        let session = self.open(caller, device, input.port, "/").await?;
        let route = self.authorized_route(caller, device).await?;
        self.proxy
            .request_stream(
                caller,
                route,
                ProxyRequestInput {
                    session,
                    method: input.method,
                    path: input.path,
                    headers: input.headers,
                    body: input.body,
                },
            )
            .await
    }

    /// Close a single caller-owned proxy route.
    ///
    /// # Errors
    /// Rejects missing, ungranted or disconnected resources.
    pub async fn close(
        &self,
        caller: &PrincipalRef,
        device: DeviceUuid,
        session: ProxySessionUuid,
    ) -> Result<(), ProxyError> {
        let route = self.authorized_route(caller, device).await?;
        self.proxy.close(caller, route, session).await
    }
}

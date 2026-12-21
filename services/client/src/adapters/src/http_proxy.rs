//! Device-owned, startup-opted-in loopback HTTP routes and streamed requests.
//! This adapter never opens inbound device ports and never follows redirects.
use crate::{wire, wire_terminal};
use bytes::Bytes;
use http::{HeaderName, HeaderValue, Method, Request, Uri};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use rdc_protocol_wire::{DecodeLimits, validate_envelope};
use remote_device_commander_domain::{Error, ProxyPolicy};
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    num::NonZeroU16,
    sync::Arc,
    time::Duration,
};
use tokio::sync::{Semaphore, mpsc};

/// Locally approved, literal-loopback HTTP destination. Its constructor
/// is private to the startup-policy route registry.
#[derive(Clone)]
pub struct ApprovedRequest {
    target: SocketAddr,
    path: String,
}

#[derive(Clone)]
struct Route {
    address: IpAddr,
    port: NonZeroU16,
    base_path: String,
}

/// A bounded device route registry, not an HTTP server or MCP session manager.
pub struct ProxyRoutes {
    policy: ProxyPolicy,
    routes: BTreeMap<[u8; 16], Route>,
}

impl ProxyRoutes {
    /// Create a process-lifetime policy, fixed by local startup configuration.
    #[must_use]
    pub fn new(enabled: bool) -> Self {
        Self {
            policy: ProxyPolicy::at_startup(true, enabled),
            routes: BTreeMap::new(),
        }
    }

    /// Invalidate all previous routes following a fresh control handshake.
    /// The local startup enablement remains immutable.
    pub fn reset_routes(&mut self) {
        self.routes.clear();
    }

    /// Register one literal-loopback port without dialing it.
    ///
    /// # Errors
    /// Rejects disabled proxy, invalid address/port/path and budget exhaustion.
    pub fn open(&mut self, request: &wire::OpenProxy) -> Result<wire::ProxySession, Error> {
        self.policy.authorize()?;
        let address = match wire::LoopbackAddress::try_from(request.address) {
            Ok(wire::LoopbackAddress::Ipv4) => IpAddr::V4(Ipv4Addr::LOCALHOST),
            Ok(wire::LoopbackAddress::Ipv6) => IpAddr::V6(Ipv6Addr::LOCALHOST),
            _ => return Err(Error::InvalidArgument),
        };
        let port = u16::try_from(request.port)
            .ok()
            .and_then(NonZeroU16::new)
            .ok_or(Error::InvalidArgument)?;
        let path = request.base_path.as_str();
        if path.is_empty()
            || !path.starts_with('/')
            || path.starts_with("//")
            || path.len() > 4096
            || path.contains(['\\', '\0', '?', '#'])
        {
            return Err(Error::InvalidArgument);
        }
        if self.routes.len() >= 4 {
            return Err(Error::ResourceExhausted);
        }
        let uuid = *uuid::Uuid::new_v4().as_bytes();
        self.routes.insert(
            uuid,
            Route {
                address,
                port,
                base_path: path.to_owned(),
            },
        );
        Ok(wire::ProxySession {
            proxy_session_uuid: Some(wire::Uuid {
                value: uuid.to_vec(),
            }),
            address: request.address,
            port: request.port,
            base_path: request.base_path.clone(),
        })
    }

    /// Drop only the selected registered port.
    ///
    /// # Errors
    /// Rejects disabled proxy, unknown or malformed route IDs.
    pub fn close(&mut self, id: &wire::Uuid) -> Result<(), Error> {
        self.policy.authorize()?;
        let identity: [u8; 16] = id
            .value
            .as_slice()
            .try_into()
            .map_err(|_| Error::InvalidArgument)?;
        self.routes
            .remove(&identity)
            .ok_or(Error::SessionNotFound)?;
        Ok(())
    }

    /// Snapshot the routes without dialing any loopback port.
    ///
    /// # Errors
    /// Returns disabled when proxy is not opted-in at startup.
    pub fn list(&self) -> Result<Vec<wire::ProxySession>, Error> {
        self.policy.authorize()?;
        Ok(self
            .routes
            .iter()
            .map(|(id, route)| wire::ProxySession {
                proxy_session_uuid: Some(wire::Uuid { value: id.to_vec() }),
                address: match route.address {
                    IpAddr::V4(_) => wire::LoopbackAddress::Ipv4.into(),
                    IpAddr::V6(_) => wire::LoopbackAddress::Ipv6.into(),
                },
                port: u32::from(route.port.get()),
                base_path: route.base_path.clone(),
            })
            .collect())
    }

    /// Resolve a known route to an immutable approved HTTP request endpoint.
    ///
    /// # Errors
    /// Rejects any unregistered/disabled target or invalid relative path.
    pub fn approve(&self, request: &wire::RequestProxy) -> Result<ApprovedRequest, Error> {
        self.policy.authorize()?;
        let id: [u8; 16] = request
            .proxy_session_uuid
            .as_ref()
            .ok_or(Error::InvalidArgument)?
            .value
            .as_slice()
            .try_into()
            .map_err(|_| Error::InvalidArgument)?;
        let route = self.routes.get(&id).ok_or(Error::SessionNotFound)?;
        if request.relative_path.is_empty()
            || !request.relative_path.starts_with('/')
            || request.relative_path.starts_with("//")
            || request.relative_path.contains(['\\', '\0'])
            || request.relative_path.len() > 4096
        {
            return Err(Error::InvalidArgument);
        }
        let path = if route.base_path == "/" {
            request.relative_path.clone()
        } else {
            format!(
                "{}{}",
                route.base_path.trim_end_matches('/'),
                request.relative_path
            )
        };
        if path.len() > 4096 {
            return Err(Error::InvalidArgument);
        }
        Ok(ApprovedRequest {
            target: SocketAddr::new(route.address, route.port.get()),
            path,
        })
    }
}

fn safe_header(name: &str) -> bool {
    !matches!(
        name.to_ascii_lowercase().as_str(),
        "host"
            | "connection"
            | "keep-alive"
            | "proxy-connection"
            | "transfer-encoding"
            | "upgrade"
            | "te"
            | "trailer"
            | "proxy-authorization"
            | "proxy-authenticate"
            | "content-length"
            | "accept-encoding"
    )
}

/// Translate an authenticated control command into one owned proxy route.
///
/// # Errors
/// Rejects disabled/unknown routes, invalid input and malformed command frames.
pub fn dispatch(
    routes: &mut ProxyRoutes,
    envelope: wire::Envelope,
) -> Result<wire::Envelope, Error> {
    validate_envelope(&envelope, DecodeLimits::default()).map_err(|_| Error::InvalidArgument)?;
    let Some(wire::envelope::Payload::Command(command)) = envelope.payload else {
        return Err(Error::InvalidArgument);
    };
    let result = match command.action.ok_or(Error::InvalidArgument)? {
        wire::command::Action::OpenProxy(request) => routes
            .open(&request)
            .map(wire::command_result::Result::Proxy),
        wire::command::Action::CloseProxy(request) => {
            routes.close(
                request
                    .proxy_session_uuid
                    .as_ref()
                    .ok_or(Error::InvalidArgument)?,
            )?;
            Ok(wire::command_result::Result::Acknowledged(wire::Empty {}))
        }
        wire::command::Action::ListProxies(_) => routes
            .list()
            .map(|sessions| wire::command_result::Result::Proxies(wire::ProxyList { sessions })),
        _ => Err(Error::CapabilityDisabled),
    };
    let (state, result) = match result {
        Ok(output) => (wire::OperationState::Completed, output),
        Err(error) => (
            wire::OperationState::Failed,
            wire::command_result::Result::Failure(wire_terminal::failure(error)),
        ),
    };
    Ok(wire::Envelope {
        version: Some(wire::ProtocolVersion { major: 1, minor: 0 }),
        message_uuid: Some(wire_terminal::new_message_uuid()),
        fence: envelope.fence,
        operation_uuid: envelope.operation_uuid,
        trace_context: envelope.trace_context,
        payload: Some(wire::envelope::Payload::CommandResult(Box::new(
            wire::CommandResult {
                handler_duration_us: None,
                state: state.into(),
                result: Some(result),
            },
        ))),
    })
}

struct ConnectionTask(tokio::task::JoinHandle<()>);
impl Drop for ConnectionTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn forward_body(
    mut body: hyper::body::Incoming,
    proxy: Option<&wire::Uuid>,
    stream: Option<&wire::Uuid>,
    tx: &mpsc::Sender<wire::ProxyEvent>,
    idle_timeout: Duration,
    credit: Option<&Arc<Semaphore>>,
) -> Result<(), Error> {
    let mut offset = 0_u64;
    loop {
        let frame = tokio::time::timeout(idle_timeout, body.frame())
            .await
            .map_err(|_| Error::DeadlineExceeded)?;
        match frame {
            Some(Ok(frame)) => {
                if let Some(data) = frame.data_ref() {
                    for bytes in data.chunks(65_536) {
                        let start = offset;
                        offset = offset
                            .checked_add(bytes.len() as u64)
                            .ok_or(Error::ResourceExhausted)?;
                        if credit.is_none() && offset > 1_048_576 {
                            return Err(Error::ResourceExhausted);
                        }
                        let permit = if let Some(credit) = credit {
                            Some(
                                tokio::time::timeout(
                                    idle_timeout,
                                    credit.clone().acquire_many_owned(
                                        u32::try_from(bytes.len())
                                            .map_err(|_| Error::ResourceExhausted)?,
                                    ),
                                )
                                .await
                                .map_err(|_| Error::DeadlineExceeded)?
                                .map_err(|_| Error::DeviceUnavailable)?,
                            )
                        } else {
                            None
                        };
                        tx.send(wire::ProxyEvent {
                            proxy_session_uuid: proxy.cloned(),
                            stream_uuid: stream.cloned(),
                            event: Some(wire::proxy_event::Event::Body(wire::ProxyBodyChunk {
                                offset: start,
                                data: bytes.to_vec(),
                            })),
                        })
                        .await
                        .map_err(|_| Error::DeviceUnavailable)?;
                        if let Some(permit) = permit {
                            permit.forget();
                        }
                    }
                }
            }
            Some(Err(_)) => return Err(Error::DeviceUnavailable),
            None => return Ok(()),
        }
    }
}

/// Forward a bounded control-plane request without response byte credit.
/// The public Gateway uses `forward_with_credit` for long-lived HTTP/SSE.
///
/// # Errors
/// Rejects an inaccessible target, a failed local HTTP call or a stalled stream.
pub async fn forward(
    approved: ApprovedRequest,
    request: wire::RequestProxy,
    tx: mpsc::Sender<wire::ProxyEvent>,
    idle_timeout: Duration,
) -> Result<(), Error> {
    forward_with_credit(approved, request, tx, idle_timeout, None).await
}

/// Execute one bounded HTTP/1.1 request to a literal local address only.
/// Send head, body and completion in order via a bounded queue; no redirects,
/// request recursion, or loading an entire SSE stream into memory.
///
/// # Errors
/// Maps local HTTP, backpressure and timeouts to bounded device errors.
pub async fn forward_with_credit(
    approved: ApprovedRequest,
    request: wire::RequestProxy,
    tx: mpsc::Sender<wire::ProxyEvent>,
    idle_timeout: Duration,
    credit: Option<Arc<Semaphore>>,
) -> Result<(), Error> {
    let ApprovedRequest { target, path } = approved;
    let method =
        Method::from_bytes(request.method.as_bytes()).map_err(|_| Error::InvalidArgument)?;
    let uri: Uri = path.parse().map_err(|_| Error::InvalidArgument)?;
    // RFC 9112 requires Host for HTTP/1.1. Derive it solely from the
    // already authorized literal-loopback socket, never from caller headers.
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(http::header::HOST, target.to_string());
    for header in &request.headers {
        if !safe_header(&header.name) {
            continue;
        }
        let name =
            HeaderName::from_bytes(header.name.as_bytes()).map_err(|_| Error::InvalidArgument)?;
        let value = HeaderValue::from_str(&header.value).map_err(|_| Error::InvalidArgument)?;
        builder = builder.header(name, value);
    }
    let http_request = builder
        .body(Full::new(Bytes::from(request.body)))
        .map_err(|_| Error::InvalidArgument)?;

    let socket = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::TcpStream::connect(target),
    )
    .await
    .map_err(|_| Error::DeadlineExceeded)?
    .map_err(|_| Error::DeviceUnavailable)?;
    let (mut sender, conn) = tokio::time::timeout(
        Duration::from_secs(5),
        http1::handshake(TokioIo::new(socket)),
    )
    .await
    .map_err(|_| Error::DeadlineExceeded)?
    .map_err(|_| Error::DeviceUnavailable)?;
    let _connection = ConnectionTask(tokio::spawn(async move {
        let _ = conn.await;
    }));
    let response = tokio::time::timeout(idle_timeout, sender.send_request(http_request))
        .await
        .map_err(|_| Error::DeadlineExceeded)?
        .map_err(|_| Error::DeviceUnavailable)?;
    // A 3xx response never initiates an automatic request to its Location.
    // Also refuse to hand a remote/external redirect to the caller as an
    // implicit instruction to leave the approved loopback origin.
    if response.status().is_redirection()
        && let Some(location) = response.headers().get(http::header::LOCATION)
    {
        let text = location.to_str().map_err(|_| Error::InvalidArgument)?;
        if !text.starts_with('/') || text.starts_with("//") || text.contains('\\') {
            return Err(Error::InvalidArgument);
        }
    }

    let id = request.proxy_session_uuid;
    let stream = request.stream_uuid;
    let head = wire::ProxyEvent {
        proxy_session_uuid: id.clone(),
        stream_uuid: stream.clone(),
        event: Some(wire::proxy_event::Event::Head(wire::ProxyResponseHead {
            status: u32::from(response.status().as_u16()),
            headers: response
                .headers()
                .iter()
                .filter(|(name, _)| safe_header(name.as_str()))
                .filter_map(|(name, value)| {
                    value.to_str().ok().map(|text| wire::Header {
                        name: name.as_str().to_owned(),
                        value: text.to_owned(),
                    })
                })
                .collect(),
        })),
    };
    tx.send(head).await.map_err(|_| Error::DeviceUnavailable)?;
    forward_body(
        response.into_body(),
        id.as_ref(),
        stream.as_ref(),
        &tx,
        idle_timeout,
        credit.as_ref(),
    )
    .await?;
    tx.send(wire::ProxyEvent {
        proxy_session_uuid: id,
        stream_uuid: stream,
        event: Some(wire::proxy_event::Event::Complete(wire::Empty {})),
    })
    .await
    .map_err(|_| Error::DeviceUnavailable)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(port: u32) -> wire::OpenProxy {
        wire::OpenProxy {
            address: wire::LoopbackAddress::Ipv4.into(),
            port,
            base_path: "/".into(),
        }
    }

    fn request(session: wire::Uuid, relative_path: &str) -> wire::RequestProxy {
        wire::RequestProxy {
            proxy_session_uuid: Some(session),
            stream_uuid: Some(wire::Uuid { value: vec![8; 16] }),
            method: "GET".into(),
            relative_path: relative_path.into(),
            headers: Vec::new(),
            body: Vec::new(),
            end_of_body: true,
            stream_response: false,
        }
    }

    #[test]
    fn default_off_and_disabled_route_never_dial_loopback() {
        let mut disabled = ProxyRoutes::new(false);
        assert!(matches!(
            disabled.open(&open(18888)),
            Err(Error::CapabilityDisabled)
        ));
        assert!(matches!(disabled.list(), Err(Error::CapabilityDisabled)));
        assert!(matches!(
            disabled.approve(&request(wire::Uuid { value: vec![2; 16] }, "/health")),
            Err(Error::CapabilityDisabled)
        ));
    }

    #[test]
    fn only_registered_literal_loopback_is_addressable() -> Result<(), Error> {
        let mut registry = ProxyRoutes::new(true);
        let entry = registry.open(&open(18888))?;
        let id = entry.proxy_session_uuid.ok_or(Error::Internal)?;
        assert_eq!(registry.list()?.len(), 1);
        let selected = registry.approve(&request(id.clone(), "/health"))?;
        assert_eq!(
            selected.target,
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 18888)
        );
        assert_eq!(selected.path, "/health");
        assert!(matches!(
            registry.approve(&request(wire::Uuid { value: vec![7; 16] }, "/health")),
            Err(Error::SessionNotFound)
        ));
        for path in ["//not-origin", "http://evil.example/", "\\wrong"] {
            assert!(matches!(
                registry.approve(&request(id.clone(), path)),
                Err(Error::InvalidArgument)
            ));
        }
        registry.reset_routes();
        assert!(matches!(
            registry.approve(&request(id, "/health")),
            Err(Error::SessionNotFound)
        ));
        Ok(())
    }

    #[tokio::test]
    async fn local_proxy_constructs_http11_host_from_approved_loopback_not_caller()
    -> Result<(), Box<dyn std::error::Error>> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let upstream = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await?;
            let mut buffer = [0_u8; 2048];
            let n = socket.read(&mut buffer).await?;
            let request = String::from_utf8_lossy(&buffer[..n]).to_ascii_lowercase();
            assert!(
                request.contains(&format!("\r\nhost: 127.0.0.1:{port}\r\n")),
                "HTTP/1.1 requires the approved literal loopback Host header"
            );
            assert!(!request.contains("evil.remote"));
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                .await?;
            Ok::<(), std::io::Error>(())
        });
        let mut routes = ProxyRoutes::new(true);
        let session = routes
            .open(&open(u32::from(port)))
            .map_err(|e| format!("{e:?}"))?
            .proxy_session_uuid
            .ok_or("missing session")?;
        let mut call = request(session, "/health");
        call.headers.push(wire::Header {
            name: "host".into(),
            value: "evil.remote".into(),
        });
        let approved = routes.approve(&call).map_err(|e| format!("{e:?}"))?;
        let (tx, mut rx) = mpsc::channel(4);
        forward(approved, call, tx, Duration::from_secs(3))
            .await
            .map_err(|e| format!("{e:?}"))?;
        let head = rx.recv().await.ok_or("missing response")?;
        assert!(matches!(
            head.event,
            Some(wire::proxy_event::Event::Head(wire::ProxyResponseHead {
                status: 200,
                ..
            }))
        ));
        upstream.await??;
        Ok(())
    }

    #[tokio::test]
    async fn streamed_local_body_can_exceed_json_limit_without_unbounded_queue()
    -> Result<(), Box<dyn std::error::Error>> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let total = 65_536_usize * 18;
        let upstream = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await?;
            let mut received = [0_u8; 1024];
            assert!(socket.read(&mut received).await? > 0);
            socket.write_all(
                format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {total}\r\n\r\n")
                    .as_bytes(),
            ).await?;
            for _ in 0..18 {
                socket.write_all(&vec![b'X'; 65_536]).await?;
            }
            Ok::<(), std::io::Error>(())
        });
        let mut routes = ProxyRoutes::new(true);
        let session = routes
            .open(&open(u32::from(port)))
            .map_err(|error| format!("{error:?}"))?
            .proxy_session_uuid
            .ok_or("missing proxy session")?;
        let mut call = request(session, "/events");
        call.stream_response = true;
        let approved = routes
            .approve(&call)
            .map_err(|error| format!("{error:?}"))?;
        let credit = Arc::new(Semaphore::new(0));
        let (tx, mut rx) = mpsc::channel(4);
        let worker = tokio::spawn(forward_with_credit(
            approved,
            call,
            tx,
            Duration::from_secs(5),
            Some(credit.clone()),
        ));
        let first = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await?
            .ok_or("missing response head")?;
        assert!(matches!(
            first.event,
            Some(wire::proxy_event::Event::Head(_))
        ));
        credit.add_permits(65_536);
        let mut received = 0_usize;
        loop {
            let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await?
                .ok_or("stream interrupted")?;
            match event.event {
                Some(wire::proxy_event::Event::Body(chunk)) => {
                    assert_eq!(usize::try_from(chunk.offset)?, received);
                    received += chunk.data.len();
                    credit.add_permits(chunk.data.len());
                }
                Some(wire::proxy_event::Event::Complete(_)) => break,
                _ => return Err("unexpected large stream result".into()),
            }
        }
        assert_eq!(received, total);
        worker.await?.map_err(|error| format!("{error:?}"))?;
        upstream.await??;
        Ok(())
    }

    #[tokio::test]
    async fn local_sse_waits_for_response_credit_before_forwarding_body()
    -> Result<(), Box<dyn std::error::Error>> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let (written, ready) = tokio::sync::oneshot::channel();
        let upstream = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await?;
            let mut request_bytes = [0_u8; 1024];
            assert!(socket.read(&mut request_bytes).await? > 0);
            let sse = b"data: first\n\ndata: second\n\n";
            socket.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n",
                    sse.len(),
                )
                .as_bytes(),
            ).await?;
            socket.write_all(sse).await?;
            let _ = written.send(());
            Ok::<(), std::io::Error>(())
        });
        let mut routes = ProxyRoutes::new(true);
        let session = routes
            .open(&open(u32::from(port)))
            .map_err(|error| format!("{error:?}"))?
            .proxy_session_uuid
            .ok_or("missing proxy session")?;
        let mut call = request(session, "/mcp");
        call.stream_response = true;
        let approved = routes
            .approve(&call)
            .map_err(|error| format!("{error:?}"))?;
        let credit = Arc::new(Semaphore::new(0));
        let (tx, mut rx) = mpsc::channel(4);
        let task = tokio::spawn(forward_with_credit(
            approved,
            call,
            tx,
            Duration::from_secs(2),
            Some(credit.clone()),
        ));
        let head = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await?
            .ok_or("missing HTTP response head")?;
        assert!(matches!(
            head.event,
            Some(wire::proxy_event::Event::Head(_))
        ));
        ready.await?;
        assert!(
            tokio::time::timeout(Duration::from_millis(40), rx.recv())
                .await
                .is_err(),
            "SSE escaped to data socket without consumer credit",
        );
        credit.add_permits(65_536);
        let mut bytes = Vec::new();
        loop {
            let event = tokio::time::timeout(Duration::from_secs(2), rx.recv())
                .await?
                .ok_or("SSE stream closed early")?;
            match event.event {
                Some(wire::proxy_event::Event::Body(body)) => bytes.extend(body.data),
                Some(wire::proxy_event::Event::Complete(_)) => break,
                _ => return Err("unexpected SSE event".into()),
            }
        }
        assert_eq!(bytes, b"data: first\n\ndata: second\n\n");
        task.await?.map_err(|error| format!("{error:?}"))?;
        upstream.await??;
        Ok(())
    }

    #[tokio::test]
    async fn delayed_http_headers_expire_at_negotiated_idle_limit()
    -> Result<(), Box<dyn std::error::Error>> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let upstream = tokio::spawn(async move {
            let (mut connection, _) = listener.accept().await?;
            let mut buffer = [0_u8; 512];
            let read = connection.read(&mut buffer).await?;
            assert!(read > 0, "upstream never received the HTTP request");
            tokio::time::sleep(Duration::from_millis(180)).await;
            let _ = connection
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                .await;
            Ok::<(), std::io::Error>(())
        });

        let mut registry = ProxyRoutes::new(true);
        let route = registry
            .open(&open(u32::from(port)))
            .map_err(|_| "test proxy registration rejected")?;
        let request = request(
            route
                .proxy_session_uuid
                .ok_or("test proxy session missing")?,
            "/slow",
        );
        let approved = registry
            .approve(&request)
            .map_err(|_| "test proxy request was not authorized")?;
        let (events, mut received) = mpsc::channel(4);
        let result = forward(approved, request, events, Duration::from_millis(40)).await;
        assert_eq!(result, Err(Error::DeadlineExceeded));
        assert!(
            received.try_recv().is_err(),
            "HTTP headers escaped after timeout"
        );
        upstream.abort();
        let _ = upstream.await;
        Ok(())
    }

    #[test]
    fn invalid_ports_and_remote_authorities_never_register() -> Result<(), Error> {
        let mut registry = ProxyRoutes::new(true);
        assert!(matches!(
            registry.open(&open(0)),
            Err(Error::InvalidArgument)
        ));
        assert!(matches!(
            registry.open(&open(65536)),
            Err(Error::InvalidArgument)
        ));
        assert!(matches!(
            registry.open(&wire::OpenProxy {
                base_path: "//evil.example".into(),
                ..open(8080)
            }),
            Err(Error::InvalidArgument)
        ));
        assert_eq!(registry.list()?.len(), 0);
        assert!(!safe_header("host"));
        assert!(!safe_header("connection"));
        assert!(safe_header("content-type"));
        Ok(())
    }
}

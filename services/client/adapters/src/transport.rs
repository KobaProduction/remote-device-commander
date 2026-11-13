//! Outbound-only TLS1.3 gRPC/WSS. Both transports carry the shared Protobuf envelope.
use prost::Message as _;
use rdc_client_domain::Error;
use rdc_protocol_wire::{DecodeLimits, decode_envelope, v1::Envelope, validate_envelope};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use zeroize::Zeroizing;

const MAX_FRAME: usize = 1024 * 1024;
const QUEUE: usize = 16;

#[cfg(feature = "grpc")]
mod grpc {
    include!(concat!(env!("OUT_DIR"), "/rdc.device.v1.rs"));
}

/// Selected adapter; no server listener is included in the client.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransportKind {
    /// Bidirectional gRPC with the client-only generated service binding.
    Grpc,
    /// One Protobuf envelope per bounded binary WebSocket message.
    Wss,
}

/// Validated device credentials; private key bytes never implement Debug/logging.
pub struct TlsCredentials {
    roots: Vec<CertificateDer<'static>>,
    chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
}
impl TlsCredentials {
    /// Parse operator-provisioned CA, approved leaf chain and private key PEM.
    ///
    /// # Errors
    /// Rejects missing/malformed material and incompatible certificate/key pairs.
    pub fn from_pem(ca: &[u8], certificate: &[u8], key: &[u8]) -> Result<Self, Error> {
        if ca.len() > 65536 || certificate.len() > 65536 || key.len() > 65536 {
            return Err(Error::Unauthenticated);
        }
        let roots = rustls_pemfile::certs(&mut Cursor::new(ca))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| Error::Unauthenticated)?;
        let chain = rustls_pemfile::certs(&mut Cursor::new(certificate))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| Error::Unauthenticated)?;
        let key = rustls_pemfile::private_key(&mut Cursor::new(key))
            .map_err(|_| Error::Unauthenticated)?
            .ok_or(Error::Unauthenticated)?;
        if roots.is_empty() || chain.is_empty() {
            return Err(Error::Unauthenticated);
        }
        let credentials = Self { roots, chain, key };
        credentials.config(b"h2")?;
        Ok(credentials)
    }
    /// Read bounded operator-provided identity files without exposing contents.
    ///
    /// # Errors
    /// Returns authentication failure for unreadable, oversized or invalid PEM.
    pub async fn from_files(ca: &Path, certificate: &Path, key: &Path) -> Result<Self, Error> {
        let ca = pem_file(ca).await?;
        let certificate = pem_file(certificate).await?;
        let key = Zeroizing::new(pem_file(key).await?);
        Self::from_pem(&ca, &certificate, &key)
    }
    fn config(&self, alpn: &[u8]) -> Result<Arc<ClientConfig>, Error> {
        let mut roots = RootCertStore::empty();
        for root in &self.roots {
            roots
                .add(root.clone())
                .map_err(|_| Error::Unauthenticated)?;
        }
        let builder =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_protocol_versions(&[&rustls::version::TLS13])
                .map_err(|_| Error::Unauthenticated)?;
        let mut config = builder
            .with_root_certificates(roots)
            .with_client_auth_cert(self.chain.clone(), self.key.clone_key())
            .map_err(|_| Error::Unauthenticated)?;
        config.alpn_protocols = vec![alpn.to_vec()];
        Ok(Arc::new(config))
    }
}

async fn pem_file(path: &Path) -> Result<Vec<u8>, Error> {
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|_| Error::Unauthenticated)?;
    let mut bytes = Vec::new();
    file.take(65537)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| Error::Unauthenticated)?;
    if bytes.len() > 65536 {
        return Err(Error::Unauthenticated);
    }
    Ok(bytes)
}

/// Validate the complete transport URL before any DNS or socket operation.
///
/// # Errors
/// Rejects plaintext schemes, userinfo, query strings and unknown service paths.
pub fn validate_endpoint(kind: TransportKind, address: &str) -> Result<(), Error> {
    if address.len() > 2048 {
        return Err(Error::InvalidArgument);
    }
    let uri: http::Uri = address.parse().map_err(|_| Error::InvalidArgument)?;
    let authority = uri.authority().ok_or(Error::InvalidArgument)?;
    if uri.host().is_none_or(str::is_empty)
        || authority.as_str().contains(['@', '%'])
        || uri.query().is_some()
        || uri.port_u16() == Some(0)
    {
        return Err(Error::InvalidArgument);
    }
    let valid = match kind {
        TransportKind::Grpc => uri.scheme_str() == Some("https") && uri.path() == "/",
        TransportKind::Wss => uri.scheme_str() == Some("wss") && uri.path() == "/device/v1/connect",
    };
    if valid {
        Ok(())
    } else {
        Err(Error::InvalidArgument)
    }
}

fn checked(envelope: &Envelope) -> Result<(), Error> {
    if envelope.encoded_len() > MAX_FRAME {
        return Err(Error::ResourceExhausted);
    }
    validate_envelope(envelope, DecodeLimits::default()).map_err(|_| Error::InvalidArgument)
}

/// Bounded connection lifetime. Dropping it cancels only transport, retaining device resources.
pub struct Connection {
    outgoing: mpsc::Sender<Envelope>,
    incoming: mpsc::Receiver<Result<Envelope, Error>>,
    pump: tokio::task::JoinHandle<()>,
}
impl Connection {
    /// Queue one structurally valid envelope without unbounded buffering.
    ///
    /// # Errors
    /// Returns bounded-pressure, disconnected or structural input failures.
    pub fn send(&self, envelope: Envelope) -> Result<(), Error> {
        checked(&envelope)?;
        self.outgoing
            .try_send(envelope)
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => Error::ResourceExhausted,
                mpsc::error::TrySendError::Closed(_) => Error::DeviceUnavailable,
            })
    }
    /// Receive one bounded decoded envelope; receipt grants no route authority.
    ///
    /// # Errors
    /// Returns peer framing/TLS/transport failure without replaying mutations.
    pub async fn receive(&mut self) -> Result<Envelope, Error> {
        self.incoming.recv().await.ok_or(Error::DeviceUnavailable)?
    }
}
impl Drop for Connection {
    fn drop(&mut self) {
        self.pump.abort();
    }
}

/// Connect with verified server identity and the approved device key over TLS1.3.
///
/// # Errors
/// Rejects disabled adapters, malformed Hello, invalid URLs, TLS or transport failure.
pub async fn connect(
    kind: TransportKind,
    address: &str,
    credentials: &TlsCredentials,
    hello: Envelope,
) -> Result<Connection, Error> {
    validate_endpoint(kind, address)?;
    checked(&hello)?;
    if !matches!(
        hello.payload,
        Some(rdc_protocol_wire::v1::envelope::Payload::ClientHello(_))
    ) {
        return Err(Error::InvalidArgument);
    }
    match kind {
        #[cfg(feature = "grpc")]
        TransportKind::Grpc => connect_grpc(address, credentials, hello).await,
        #[cfg(feature = "wss")]
        TransportKind::Wss => connect_wss(address, credentials, hello).await,
        #[allow(unreachable_patterns)]
        _ => Err(Error::CapabilityDisabled),
    }
}

#[cfg(feature = "grpc")]
async fn connect_grpc(
    address: &str,
    credentials: &TlsCredentials,
    hello: Envelope,
) -> Result<Connection, Error> {
    let uri: http::Uri = address.parse().map_err(|_| Error::InvalidArgument)?;
    let host = uri.host().ok_or(Error::InvalidArgument)?.to_owned();
    let port = uri.port_u16().unwrap_or(443);
    let tls = tokio_rustls::TlsConnector::from(credentials.config(b"h2")?);
    let service = tower::service_fn(move |_: http::Uri| {
        let host = host.clone();
        let tls = tls.clone();
        async move {
            let tcp = tokio::net::TcpStream::connect((host.as_str(), port)).await?;
            let name = ServerName::try_from(host).map_err(std::io::Error::other)?;
            let stream = tls.connect(name, tcp).await?;
            Ok::<_, std::io::Error>(hyper_util::rt::TokioIo::new(stream))
        }
    });
    // Tonic's HTTPS wrapper would apply TLS again to this compulsory TLS connector.
    // Only its internal channel URI is HTTP; the connector always verifies TLS1.3
    // and the generated RPC client restores the original HTTPS origin below.
    let mut internal = uri.clone().into_parts();
    internal.scheme = Some(http::uri::Scheme::HTTP);
    let internal = http::Uri::from_parts(internal).map_err(|_| Error::InvalidArgument)?;
    let channel = tonic::transport::Endpoint::from_shared(internal.to_string())
        .map_err(|_| Error::InvalidArgument)?
        .connect_timeout(Duration::from_secs(5))
        .connect_with_connector(service)
        .await
        .map_err(|_| Error::Unauthenticated)?;
    let mut client = grpc::device_channel_client::DeviceChannelClient::with_origin(channel, uri)
        .max_decoding_message_size(MAX_FRAME)
        .max_encoding_message_size(MAX_FRAME);
    let (outgoing, messages) = mpsc::channel(QUEUE);
    outgoing.try_send(hello).map_err(|_| Error::Internal)?;
    let response = tokio::time::timeout(
        Duration::from_secs(5),
        client.connect(tokio_stream::wrappers::ReceiverStream::new(messages)),
    )
    .await
    .map_err(|_| Error::DeadlineExceeded)?
    .map_err(|_| Error::Unauthenticated)?;
    let mut stream = response.into_inner();
    let (sender, incoming) = mpsc::channel(QUEUE);
    let pump = tokio::spawn(async move {
        loop {
            let next = match stream.message().await {
                Ok(Some(message)) => checked(&message).map(|()| message),
                _ => Err(Error::DeviceUnavailable),
            };
            let failed = next.is_err();
            if sender.send(next).await.is_err() || failed {
                break;
            }
        }
    });
    Ok(Connection {
        outgoing,
        incoming,
        pump,
    })
}

#[cfg(feature = "wss")]
async fn connect_wss(
    address: &str,
    credentials: &TlsCredentials,
    hello: Envelope,
) -> Result<Connection, Error> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{
        Connector,
        tungstenite::{Message, protocol::WebSocketConfig},
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME))
        .max_frame_size(Some(MAX_FRAME))
        .write_buffer_size(0)
        .max_write_buffer_size(2 * MAX_FRAME);
    let connector = Connector::Rustls(credentials.config(b"http/1.1")?);
    let (mut socket, _) = tokio::time::timeout(
        Duration::from_secs(5),
        tokio_tungstenite::connect_async_tls_with_config(
            address,
            Some(config),
            true,
            Some(connector),
        ),
    )
    .await
    .map_err(|_| Error::DeadlineExceeded)?
    .map_err(|_| Error::Unauthenticated)?;
    socket
        .send(Message::Binary(hello.encode_to_vec().into()))
        .await
        .map_err(|_| Error::DeviceUnavailable)?;
    let (outgoing, mut messages) = mpsc::channel::<Envelope>(QUEUE);
    let (sender, incoming) = mpsc::channel(QUEUE);
    let pump = tokio::spawn(async move {
        loop {
            tokio::select! {
                outgoing = messages.recv() => {
                    let Some(outgoing) = outgoing else { break; };
                    if socket.send(Message::Binary(outgoing.encode_to_vec().into())).await.is_err() { break; }
                }
                next = socket.next() => {
                    let next = match next {
                        Some(Ok(Message::Binary(bytes))) => decode_envelope(&bytes, DecodeLimits::default()).map_err(|_| Error::InvalidArgument),
                        Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                        _ => Err(Error::DeviceUnavailable),
                    };
                    let failed = next.is_err();
                    if sender.send(next).await.is_err() || failed { break; }
                }
            }
        }
    });
    Ok(Connection {
        outgoing,
        incoming,
        pump,
    })
}

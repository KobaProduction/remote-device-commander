//! Outbound-only TLS1.3 gRPC/WSS. Both transports carry the shared Protobuf envelope.
use prost::Message as _;
#[cfg(feature = "wss")]
use rdc_protocol_wire::auth::{AuthPurpose, CHALLENGE_BYTES, p256_spki, proof_message};
#[cfg(feature = "wss")]
use rdc_protocol_wire::v1::{DeviceAuthChallenge, DeviceAuthProof};
use rdc_protocol_wire::{DecodeLimits, decode_envelope, v1::Envelope, validate_envelope};
#[cfg(feature = "wss")]
use rdc_protocol_wire::{decode_data_envelope, v1, validate_data_envelope};
use remote_device_commander_domain::Error;
#[cfg(feature = "wss")]
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _},
};
#[cfg(feature = "grpc")]
use rustls::pki_types::ServerName;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ClientConfig, RootCertStore};
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use zeroize::Zeroizing;

#[cfg(feature = "wss")]
pub mod pairing;

#[cfg(feature = "wss")]
fn connection_error(error: &tokio_tungstenite::tungstenite::Error) -> Error {
    use tokio_tungstenite::tungstenite::Error as WsError;
    match error {
        WsError::Io(_) | WsError::ConnectionClosed | WsError::AlreadyClosed => {
            Error::DeviceUnavailable
        }
        WsError::Tls(_) => Error::Unauthenticated,
        WsError::Http(response)
            if response.status().as_u16() == 401 || response.status().as_u16() == 403 =>
        {
            Error::Unauthenticated
        }
        _ => Error::DeviceUnavailable,
    }
}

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

    /// Load an approved private P-256 key; Coolify supplies ordinary WSS TLS.
    /// An optional CA bundle supports isolated test proxies.
    ///
    /// # Errors
    /// Rejects missing/malformed keys and non-P-256 signing material.
    #[cfg(feature = "wss")]
    pub async fn from_wss_files(
        ca: Option<&Path>,
        key: &Path,
        server: &str,
        device_uuid: remote_device_commander_domain::DeviceUuid,
    ) -> Result<Self, Error> {
        let ca = match ca {
            Some(path) => Some(pem_file(path).await?),
            None => None,
        };
        let key = Zeroizing::new(pem_file(key).await?);
        let device_uuid = uuid::Uuid::from_bytes(device_uuid.bytes()).to_string();
        let decoded = crate::identity::decode_storage(&key, server, &device_uuid)?;
        Self::from_wss_pem(ca.as_deref(), &decoded)
    }

    /// Load a protected native identity document in memory without a separate key file.
    ///
    /// # Errors
    /// Invalid CA, key encoding or OS protection fails closed.
    #[cfg(feature = "wss")]
    pub async fn from_wss_document(
        ca: Option<&Path>,
        document: &crate::identity::profile::IdentityDocument,
    ) -> Result<Self, Error> {
        let ca = match ca {
            Some(path) => Some(pem_file(path).await?),
            None => None,
        };
        let stored = document.stored_key()?;
        let decoded =
            crate::identity::decode_storage(&stored, document.server(), document.device_uuid())?;
        Self::from_wss_pem(ca.as_deref(), &decoded)
    }

    /// Parse application-level device key without requiring an X.509 leaf cert.
    ///
    /// # Errors
    /// Fails closed on malformed or unsupported keys/trust anchors.
    #[cfg(feature = "wss")]
    pub fn from_wss_pem(ca: Option<&[u8]>, key: &[u8]) -> Result<Self, Error> {
        if ca.is_some_and(|bytes| bytes.is_empty() || bytes.len() > 65536)
            || key.is_empty()
            || key.len() > 65536
        {
            return Err(Error::Unauthenticated);
        }
        let roots = match ca {
            Some(bytes) => rustls_pemfile::certs(&mut Cursor::new(bytes))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| Error::Unauthenticated)?,
            None => Vec::new(),
        };
        if ca.is_some() && roots.is_empty() {
            return Err(Error::Unauthenticated);
        }
        let key = rustls_pemfile::private_key(&mut Cursor::new(key))
            .map_err(|_| Error::Unauthenticated)?
            .ok_or(Error::Unauthenticated)?;
        let rng = SystemRandom::new();
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, key.secret_der(), &rng)
            .map_err(|_| Error::Unauthenticated)?;
        Ok(Self {
            roots,
            chain: Vec::new(),
            key,
        })
    }

    #[cfg(feature = "wss")]
    fn wss_connector(&self) -> Result<Option<tokio_tungstenite::Connector>, Error> {
        use tokio_tungstenite::Connector;
        if self.roots.is_empty() {
            return Ok(None); // tokio-tungstenite's verified public WebPKI roots
        }
        let mut roots = RootCertStore::empty();
        for root in &self.roots {
            roots
                .add(root.clone())
                .map_err(|_| Error::Unauthenticated)?;
        }
        let config =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_protocol_versions(&[&rustls::version::TLS13])
                .map_err(|_| Error::Unauthenticated)?
                .with_root_certificates(roots)
                .with_no_client_auth();
        Ok(Some(Connector::Rustls(Arc::new(config))))
    }

    #[cfg(feature = "wss")]
    fn auth_proof(
        &self,
        nonce: &[u8],
        device_uuid: &v1::Uuid,
        purpose: AuthPurpose,
    ) -> Result<DeviceAuthProof, Error> {
        let rng = SystemRandom::new();
        let pair = EcdsaKeyPair::from_pkcs8(
            &ECDSA_P256_SHA256_FIXED_SIGNING,
            self.key.secret_der(),
            &rng,
        )
        .map_err(|_| Error::Unauthenticated)?;
        let message = proof_message(nonce, &device_uuid.value, purpose)
            .map_err(|_| Error::Unauthenticated)?;
        let signature = pair
            .sign(&rng, &message)
            .map_err(|_| Error::Unauthenticated)?;
        let spki = p256_spki(pair.public_key().as_ref()).map_err(|_| Error::Unauthenticated)?;
        Ok(DeviceAuthProof {
            device_uuid: Some(device_uuid.clone()),
            public_key_spki: spki.to_vec(),
            signature: signature.as_ref().to_vec(),
        })
    }
}

#[cfg(feature = "wss")]
async fn prove_wss(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    credentials: &TlsCredentials,
    device_uuid: &v1::Uuid,
    purpose: AuthPurpose,
) -> Result<(), Error> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    let frame = tokio::time::timeout(Duration::from_secs(5), socket.next())
        .await
        .map_err(|_| Error::DeadlineExceeded)?
        .ok_or(Error::Unauthenticated)?
        .map_err(|_| Error::Unauthenticated)?;
    let Message::Binary(bytes) = frame else {
        return Err(Error::Unauthenticated);
    };
    if bytes.len() > 128 {
        return Err(Error::Unauthenticated);
    }
    let challenge = DeviceAuthChallenge::decode(bytes).map_err(|_| Error::Unauthenticated)?;
    if challenge.nonce.len() != CHALLENGE_BYTES || challenge.nonce.iter().all(|byte| *byte == 0) {
        return Err(Error::Unauthenticated);
    }
    let proof = credentials.auth_proof(&challenge.nonce, device_uuid, purpose)?;
    tokio::time::timeout(
        Duration::from_secs(5),
        socket.send(Message::Binary(proof.encode_to_vec().into())),
    )
    .await
    .map_err(|_| Error::DeadlineExceeded)?
    .map_err(|_| Error::DeviceUnavailable)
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

/// Accept a self-hosted HTTPS origin or the canonical control WSS endpoint.
/// No userinfo, query, fragment, or alternate service path is accepted.
///
/// # Errors
/// Returns invalid argument for an unsupported or malformed origin.
pub fn normalize_server(address: &str) -> Result<String, Error> {
    if address.len() > 2048
        || address.contains(['#', '\\'])
        || address.chars().any(char::is_control)
    {
        return Err(Error::InvalidArgument);
    }
    let uri: http::Uri = address.parse().map_err(|_| Error::InvalidArgument)?;
    let result = if uri.scheme_str() == Some("https") && uri.path() == "/" && uri.query().is_none()
    {
        let authority = uri.authority().ok_or(Error::InvalidArgument)?;
        format!("wss://{authority}/device/v1/connect")
    } else {
        address.to_owned()
    };
    validate_endpoint(TransportKind::Wss, &result)?;
    Ok(result)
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
    sent_results: Option<Arc<AtomicU64>>,
    pump: tokio::task::JoinHandle<()>,
}
impl Connection {
    /// Result frames successfully written by the WSS pump, if observable.
    #[must_use]
    pub fn sent_results(&self) -> Option<u64> {
        self.sent_results
            .as_ref()
            .map(|count| count.load(Ordering::Relaxed))
    }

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

/// Prove possession for removal only. This never attaches a control route.
///
/// # Errors
/// Returns an error unless the server confirms the registration is retired.
#[cfg(feature = "wss")]
pub async fn unregister(
    control: &str,
    credentials: &TlsCredentials,
    device_uuid: &v1::Uuid,
) -> Result<(), Error> {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::{Message, protocol::WebSocketConfig};
    validate_endpoint(TransportKind::Wss, control)?;
    let prefix = control
        .strip_suffix("/device/v1/connect")
        .ok_or(Error::InvalidArgument)?;
    let endpoint = format!("{prefix}/device/v1/unregister");
    let config = WebSocketConfig::default()
        .max_message_size(Some(512))
        .max_frame_size(Some(512));
    tokio::time::timeout(Duration::from_secs(15), async {
        let (mut socket, _) = tokio_tungstenite::connect_async_tls_with_config(
            endpoint,
            Some(config),
            true,
            credentials.wss_connector()?,
        )
        .await
        .map_err(|error| connection_error(&error))?;
        prove_wss(
            &mut socket,
            credentials,
            device_uuid,
            AuthPurpose::Unregister,
        )
        .await?;
        match socket.next().await {
            Some(Ok(Message::Text(ack))) if ack.as_str() == "unregistered" => Ok(()),
            _ => Err(Error::DeviceUnavailable),
        }
    })
    .await
    .map_err(|_| Error::DeadlineExceeded)?
}

#[cfg(feature = "wss")]
fn auxiliary_endpoint(control: &str) -> Result<String, Error> {
    validate_endpoint(TransportKind::Wss, control)?;
    let mut uri = control
        .parse::<http::Uri>()
        .map_err(|_| Error::InvalidArgument)?
        .into_parts();
    uri.path_and_query = Some(http::uri::PathAndQuery::from_static("/device/v1/data"));
    Ok(http::Uri::from_parts(uri)
        .map_err(|_| Error::InvalidArgument)?
        .to_string())
}

#[cfg(feature = "wss")]
fn remaining_attach_budget(now_ms: u64, expires_unix_ms: u64) -> Result<Duration, Error> {
    let remaining_ms = expires_unix_ms
        .checked_sub(now_ms)
        .filter(|remaining| *remaining > 0)
        .ok_or(Error::DeadlineExceeded)?;
    Ok(Duration::from_millis(remaining_ms).min(Duration::from_mins(1)))
}

#[cfg(feature = "wss")]
fn data_hello(
    route: &v1::RouteFence,
    demand: &v1::DataChannelDemand,
) -> Result<v1::DataEnvelope, Error> {
    let channel = demand
        .data_channel_uuid
        .clone()
        .ok_or(Error::InvalidArgument)?;
    if channel.value.len() != 16
        || channel.value.iter().all(|byte| *byte == 0)
        || demand.nonce.len() != 32
        || demand.nonce.iter().all(|byte| *byte == 0)
        || demand.expires_unix_ms == 0
        || [
            demand.file_progress_timeout_ms,
            demand.proxy_idle_timeout_ms,
            demand.http_stream_timeout_ms,
            demand.close_grace_timeout_ms,
        ]
        .iter()
        .any(|millis| !(1..=3_600_000).contains(millis))
        || !(1..=4).contains(&demand.max_streams)
        || !(1..=65_536).contains(&demand.max_chunk_bytes)
        || demand.transfer_uuids.len() + demand.upload_uuids.len() + demand.proxy_streams.len()
            > demand.max_streams as usize
        || demand
            .transfer_uuids
            .iter()
            .chain(demand.upload_uuids.iter())
            .any(|id| id.value.len() != 16 || id.value.iter().all(|byte| *byte == 0))
        || demand
            .transfer_uuids
            .iter()
            .chain(demand.upload_uuids.iter())
            .enumerate()
            .any(|(index, value)| {
                demand
                    .transfer_uuids
                    .iter()
                    .chain(demand.upload_uuids.iter())
                    .take(index)
                    .any(|previous| previous == value)
            })
    {
        return Err(Error::InvalidArgument);
    }
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|time| u64::try_from(time.as_millis()).ok())
        .ok_or(Error::Unauthenticated)?;
    if now_ms >= demand.expires_unix_ms {
        return Err(Error::DeadlineExceeded);
    }
    let hello = v1::DataEnvelope {
        version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
        data_channel_uuid: Some(channel),
        control_fence: Some(route.clone()),
        message_uuid: Some(v1::Uuid {
            value: uuid::Uuid::new_v4().as_bytes().to_vec(),
        }),
        payload: Some(v1::data_envelope::Payload::Hello(v1::DataChannelHello {
            nonce: demand.nonce.clone(),
        })),
    };
    validate_data_envelope(&hello, DecodeLimits::default()).map_err(|_| Error::InvalidArgument)?;
    Ok(hello)
}

#[cfg(feature = "wss")]
fn verified_data_welcome(
    welcome: &v1::DataEnvelope,
    hello: &v1::DataEnvelope,
    demand: &v1::DataChannelDemand,
) -> Result<(), Error> {
    if welcome.control_fence != hello.control_fence
        || welcome.data_channel_uuid != hello.data_channel_uuid
    {
        return Err(Error::Unauthenticated);
    }
    let Some(v1::data_envelope::Payload::Welcome(ack)) = &welcome.payload else {
        return Err(Error::Unauthenticated);
    };
    if ack.max_chunk_bytes == 0
        || ack.max_chunk_bytes > demand.max_chunk_bytes
        || ack.max_streams == 0
        || ack.max_streams > demand.max_streams
    {
        return Err(Error::InvalidArgument);
    }
    Ok(())
}

#[cfg(feature = "wss")]
async fn pump_download(
    store: Arc<std::sync::Mutex<crate::files::Files>>,
    transfer: v1::Uuid,
    maximum_chunk: usize,
    progress_timeout: Duration,
    output: mpsc::Sender<v1::data_envelope::Payload>,
    mut acknowledgements: mpsc::Receiver<u64>,
) -> Result<(), Error> {
    let id = remote_device_commander_domain::TransferUuid::new(
        transfer
            .value
            .as_slice()
            .try_into()
            .map_err(|_| Error::InvalidArgument)?,
    )?;
    let mut offset = 0_u64;
    loop {
        let files = Arc::clone(&store);
        let (data, eof) = tokio::task::spawn_blocking(move || {
            files
                .lock()
                .map_err(|_| Error::Internal)?
                .read_download_chunk(id, offset, maximum_chunk.min(65_536))
        })
        .await
        .map_err(|_| Error::Internal)??;
        let expected = offset
            .checked_add(data.len() as u64)
            .ok_or(Error::InvalidArgument)?;
        tokio::time::timeout(
            progress_timeout,
            output.send(v1::data_envelope::Payload::FileChunk(v1::TransferChunk {
                transfer_uuid: Some(transfer.clone()),
                offset,
                data,
                eof,
            })),
        )
        .await
        .map_err(|_| Error::DeadlineExceeded)?
        .map_err(|_| Error::DeviceUnavailable)?;
        let acknowledged = tokio::time::timeout(progress_timeout, acknowledgements.recv())
            .await
            .map_err(|_| Error::DeadlineExceeded)?
            .ok_or(Error::DeviceUnavailable)?;
        if acknowledged != expected {
            return Err(Error::InvalidArgument);
        }
        if eof {
            return tokio::task::spawn_blocking(move || {
                store
                    .lock()
                    .map_err(|_| Error::Internal)?
                    .complete_download(id)
            })
            .await
            .map_err(|_| Error::Internal)?;
        }
        offset = acknowledged;
    }
}

#[cfg(feature = "wss")]
async fn store_upload_chunk(
    store: Arc<std::sync::Mutex<crate::files::Files>>,
    chunk: v1::TransferChunk,
) -> Result<(v1::TransferAck, bool), Error> {
    let wire_id = chunk.transfer_uuid.ok_or(Error::InvalidArgument)?;
    let id = remote_device_commander_domain::TransferUuid::new(
        wire_id
            .value
            .as_slice()
            .try_into()
            .map_err(|_| Error::InvalidArgument)?,
    )?;
    let eof = chunk.eof;
    let acknowledged = tokio::task::spawn_blocking(move || {
        store
            .lock()
            .map_err(|_| Error::Internal)?
            .write_chunk(id, chunk.offset, &chunk.data)
    })
    .await
    .map_err(|_| Error::Internal)??;
    Ok((
        v1::TransferAck {
            transfer_uuid: Some(wire_id),
            acknowledged_offset: acknowledged,
        },
        eof,
    ))
}

#[cfg(feature = "wss")]
type UploadCompletion = (Vec<u8>, Result<(v1::TransferAck, bool), Error>);

#[cfg(feature = "wss")]
struct StreamMux {
    file_sender: mpsc::Sender<v1::data_envelope::Payload>,
    file_output: mpsc::Receiver<v1::data_envelope::Payload>,
    downloads: tokio::task::JoinSet<(Vec<u8>, Result<(), Error>)>,
    acknowledgements: std::collections::BTreeMap<Vec<u8>, mpsc::Sender<u64>>,
    seen_downloads: std::collections::BTreeSet<Vec<u8>>,
    cancelled_files: std::collections::BTreeSet<Vec<u8>>,
    uploads: tokio::task::JoinSet<UploadCompletion>,
    uploading: std::collections::BTreeSet<Vec<u8>>,
    finished_uploads: std::collections::BTreeSet<Vec<u8>>,
    allowed_uploads: Vec<v1::Uuid>,
    files: Arc<std::sync::Mutex<crate::files::Files>>,
    #[cfg(feature = "http-proxy")]
    http_sender: mpsc::Sender<v1::ProxyEvent>,
    #[cfg(not(feature = "http-proxy"))]
    _http_sender: mpsc::Sender<v1::ProxyEvent>,
    http_output: mpsc::Receiver<v1::ProxyEvent>,
    http_workers: tokio::task::JoinSet<()>,
    active_http: std::collections::BTreeMap<Vec<u8>, (Vec<u8>, tokio::task::AbortHandle)>,
    #[cfg(feature = "http-proxy")]
    http_credits: std::collections::BTreeMap<Vec<u8>, Arc<tokio::sync::Semaphore>>,
    #[cfg(feature = "http-proxy")]
    proxies: Arc<std::sync::Mutex<crate::http_proxy::ProxyRoutes>>,
    maximum_chunk: usize,
    #[cfg(feature = "http-proxy")]
    http_timeout: Duration,
}

#[cfg(feature = "wss")]
impl StreamMux {
    fn start(
        connection: &DataConnection,
        files: Arc<std::sync::Mutex<crate::files::Files>>,
        proxies: &Arc<std::sync::Mutex<crate::http_proxy::ProxyRoutes>>,
    ) -> Self {
        #[cfg(not(feature = "http-proxy"))]
        let _ = &proxies;
        let (file_tx, file_output) = mpsc::channel(4);
        let (http_tx, http_output) = mpsc::channel(4);
        let mut streams = Self {
            file_sender: file_tx,
            file_output,
            downloads: tokio::task::JoinSet::new(),
            acknowledgements: std::collections::BTreeMap::new(),
            seen_downloads: std::collections::BTreeSet::new(),
            cancelled_files: std::collections::BTreeSet::new(),
            uploads: tokio::task::JoinSet::new(),
            uploading: std::collections::BTreeSet::new(),
            finished_uploads: std::collections::BTreeSet::new(),
            allowed_uploads: connection.allowed_uploads.clone(),
            files,
            #[cfg(feature = "http-proxy")]
            http_sender: http_tx,
            #[cfg(not(feature = "http-proxy"))]
            _http_sender: http_tx,
            http_output,
            http_workers: tokio::task::JoinSet::new(),
            active_http: std::collections::BTreeMap::new(),
            #[cfg(feature = "http-proxy")]
            http_credits: std::collections::BTreeMap::new(),
            #[cfg(feature = "http-proxy")]
            proxies: Arc::clone(proxies),
            maximum_chunk: connection.maximum_chunk,
            #[cfg(feature = "http-proxy")]
            http_timeout: connection.http_stream_timeout,
        };
        for transfer in &connection.allowed_transfers {
            streams.add_download(connection, transfer.clone());
        }
        streams
    }

    fn add_download(&mut self, connection: &DataConnection, transfer: v1::Uuid) {
        if !self.seen_downloads.insert(transfer.value.clone()) {
            return;
        }
        let (tx, rx) = mpsc::channel(1);
        self.acknowledgements.insert(transfer.value.clone(), tx);
        let files = Arc::clone(&self.files);
        let output = self.file_sender.clone();
        let chunk_limit = connection.maximum_chunk;
        let timeout = connection.file_progress_timeout;
        self.downloads.spawn(async move {
            let result =
                pump_download(files, transfer.clone(), chunk_limit, timeout, output, rx).await;
            (transfer.value, result)
        });
    }

    /// A new demand on the authenticated control connection may add file
    /// owners to this exact active auxiliary channel. It never reuses the
    /// single-use nonce to establish a second socket.
    fn admit_update(
        &mut self,
        connection: &DataConnection,
        update: v1::DataChannelDemand,
    ) -> Result<Vec<v1::data_envelope::Payload>, Error> {
        let offered_chunk =
            usize::try_from(update.max_chunk_bytes).map_err(|_| Error::InvalidArgument)?;
        let offered_streams =
            usize::try_from(update.max_streams).map_err(|_| Error::InvalidArgument)?;
        if update.data_channel_uuid.as_ref() != Some(&connection.channel)
            || update.nonce != connection.admission_nonce
            || offered_chunk < connection.maximum_chunk
            || offered_streams < connection.maximum_streams
            || u128::from(update.file_progress_timeout_ms)
                != connection.file_progress_timeout.as_millis()
            || u128::from(update.proxy_idle_timeout_ms) != connection.proxy_idle_timeout.as_millis()
        {
            return Err(Error::Unauthenticated);
        }
        let mut distinct = std::collections::BTreeSet::new();
        for id in update.transfer_uuids.iter().chain(&update.upload_uuids) {
            if id.value.len() != 16
                || id.value.iter().all(|byte| *byte == 0)
                || !distinct.insert(id.value.clone())
            {
                return Err(Error::InvalidArgument);
            }
        }
        let new_downloads: Vec<_> = update
            .transfer_uuids
            .into_iter()
            .filter(|id| !self.seen_downloads.contains(&id.value))
            .collect();
        let new_uploads: Vec<_> = update
            .upload_uuids
            .into_iter()
            .filter(|id| !self.allowed_uploads.contains(id))
            .collect();
        let active_uploads = self
            .allowed_uploads
            .len()
            .saturating_sub(self.finished_uploads.len());
        if self.acknowledgements.len()
            + active_uploads
            + self.active_http.len()
            + new_downloads.len()
            + new_uploads.len()
            > connection.maximum_streams
        {
            return Err(Error::ResourceExhausted);
        }
        for id in new_downloads {
            self.add_download(connection, id);
        }
        let credit_bytes =
            u32::try_from(connection.maximum_chunk).map_err(|_| Error::InvalidArgument)?;
        let grants = new_uploads
            .iter()
            .map(|id| {
                v1::data_envelope::Payload::Credit(v1::DataStreamCredit {
                    stream: Some(v1::DataStreamRef {
                        owner: Some(v1::data_stream_ref::Owner::TransferUuid(id.clone())),
                    }),
                    bytes_available: credit_bytes,
                })
            })
            .collect();
        self.allowed_uploads.extend(new_uploads);
        Ok(grants)
    }

    fn idle(&self) -> bool {
        self.acknowledgements.is_empty()
            && self.uploading.is_empty()
            && self.finished_uploads.len() == self.allowed_uploads.len()
            && self.active_http.is_empty()
    }

    fn accept(&mut self, payload: v1::data_envelope::Payload) -> Result<(), Error> {
        match payload {
            v1::data_envelope::Payload::FileAck(ack) => self.acknowledge_download(ack),
            v1::data_envelope::Payload::FileChunk(chunk) => self.receive_upload(chunk),
            v1::data_envelope::Payload::HttpRequest(request) => {
                #[cfg(feature = "http-proxy")]
                {
                    self.begin_http(request)
                }
                #[cfg(not(feature = "http-proxy"))]
                {
                    Self::begin_http(request)
                }
            }
            v1::data_envelope::Payload::Cancel(cancel) => self.cancel_stream(cancel),
            v1::data_envelope::Payload::Credit(credit) => {
                #[cfg(feature = "http-proxy")]
                {
                    self.grant_http_credit(credit)
                }
                #[cfg(not(feature = "http-proxy"))]
                {
                    let _ = credit;
                    Err(Error::CapabilityDisabled)
                }
            }
            _ => Err(Error::InvalidArgument),
        }
    }

    fn acknowledge_download(&mut self, ack: v1::TransferAck) -> Result<(), Error> {
        let id = ack.transfer_uuid.ok_or(Error::InvalidArgument)?;
        if self.cancelled_files.contains(&id.value) {
            return Ok(());
        }
        let sender = self
            .acknowledgements
            .get(&id.value)
            .ok_or(Error::InvalidArgument)?;
        sender
            .try_send(ack.acknowledged_offset)
            .map_err(|_| Error::InvalidArgument)
    }

    fn receive_upload(&mut self, chunk: v1::TransferChunk) -> Result<(), Error> {
        let id = chunk.transfer_uuid.as_ref().ok_or(Error::InvalidArgument)?;
        if self.cancelled_files.contains(&id.value) {
            return Ok(());
        }
        if !self.allowed_uploads.contains(id)
            || chunk.data.len() > self.maximum_chunk
            || (chunk.data.is_empty() && !chunk.eof)
            || self.uploading.contains(&id.value)
            || self.finished_uploads.contains(&id.value)
            || self.uploading.len() >= 4
        {
            return Err(Error::InvalidArgument);
        }
        let key = id.value.clone();
        self.uploading.insert(key.clone());
        let files = Arc::clone(&self.files);
        self.uploads
            .spawn(async move { (key, store_upload_chunk(files, chunk).await) });
        Ok(())
    }

    fn download_finished(
        &mut self,
        result: Result<(Vec<u8>, Result<(), Error>), tokio::task::JoinError>,
    ) -> Result<(), Error> {
        let (id, status) = result.map_err(|_| Error::Internal)?;
        self.acknowledgements.remove(&id);
        if status.is_err() {
            eprintln!("one auxiliary download failed; unrelated streams retained");
        }
        Ok(())
    }

    fn upload_finished(
        &mut self,
        result: Result<UploadCompletion, tokio::task::JoinError>,
    ) -> Result<Option<v1::data_envelope::Payload>, Error> {
        let (id, status) = result.map_err(|_| Error::Internal)?;
        self.uploading.remove(&id);
        if self.cancelled_files.contains(&id) {
            return Ok(None);
        }
        if let Ok((ack, eof)) = status {
            if eof {
                self.finished_uploads.insert(id);
            }
            Ok(Some(v1::data_envelope::Payload::FileAck(ack)))
        } else {
            eprintln!("one auxiliary upload failed; unrelated streams retained");
            Ok(None)
        }
    }

    #[cfg(feature = "http-proxy")]
    fn begin_http(&mut self, request: v1::RequestProxy) -> Result<(), Error> {
        let id = request
            .stream_uuid
            .as_ref()
            .ok_or(Error::InvalidArgument)?
            .value
            .clone();
        let owner = request
            .proxy_session_uuid
            .as_ref()
            .ok_or(Error::InvalidArgument)?
            .value
            .clone();
        if id.len() != 16
            || id.iter().all(|byte| *byte == 0)
            || self.active_http.contains_key(&id)
            || self.active_http.len() >= 4
        {
            return Err(Error::ResourceExhausted);
        }
        let approved = self
            .proxies
            .lock()
            .map_err(|_| Error::Internal)?
            .approve(&request)?;
        let output = self.http_sender.clone();
        let timeout = self.http_timeout;
        let credit = request
            .stream_response
            .then(|| Arc::new(tokio::sync::Semaphore::new(0)));
        let worker_credit = credit.clone();
        let task = self.http_workers.spawn(async move {
            let proxy = request.proxy_session_uuid.clone();
            let stream = request.stream_uuid.clone();
            if let Err(error) = crate::http_proxy::forward_with_credit(
                approved,
                request,
                output.clone(),
                timeout,
                worker_credit,
            )
            .await
            {
                let _ = output
                    .send(v1::ProxyEvent {
                        proxy_session_uuid: proxy,
                        stream_uuid: stream,
                        event: Some(v1::proxy_event::Event::Failure(
                            crate::wire_terminal::failure(error),
                        )),
                    })
                    .await;
            }
        });
        if let Some(credit) = credit {
            self.http_credits.insert(id.clone(), credit);
        }
        self.active_http.insert(id, (owner, task));
        Ok(())
    }

    #[cfg(not(feature = "http-proxy"))]
    fn begin_http(_request: v1::RequestProxy) -> Result<(), Error> {
        Err(Error::CapabilityDisabled)
    }

    fn cancel_file(&mut self, id: &v1::Uuid) -> Result<(), Error> {
        if id.value.len() != 16 || id.value.iter().all(|byte| *byte == 0) {
            return Err(Error::InvalidArgument);
        }
        if !self.seen_downloads.contains(&id.value)
            && !self.allowed_uploads.contains(id)
            && !self.cancelled_files.contains(&id.value)
        {
            return Err(Error::InvalidArgument);
        }
        if !self.cancelled_files.insert(id.value.clone()) {
            return Ok(());
        }
        self.acknowledgements.remove(&id.value);
        if self.allowed_uploads.contains(id) {
            self.finished_uploads.insert(id.value.clone());
        }
        let transfer = remote_device_commander_domain::TransferUuid::new(
            id.value
                .as_slice()
                .try_into()
                .map_err(|_| Error::InvalidArgument)?,
        )?;
        let store = Arc::clone(&self.files);
        tokio::task::spawn_blocking(move || {
            if let Ok(mut files) = store.lock() {
                let _ = files.cancel(transfer);
            }
        });
        Ok(())
    }

    #[cfg(feature = "http-proxy")]
    fn grant_http_credit(&mut self, credit: v1::DataStreamCredit) -> Result<(), Error> {
        let Some(v1::data_stream_ref::Owner::Proxy(proxy)) =
            credit.stream.and_then(|value| value.owner)
        else {
            return Err(Error::InvalidArgument);
        };
        let stream = proxy.stream_uuid.ok_or(Error::InvalidArgument)?.value;
        let owner = proxy
            .proxy_session_uuid
            .ok_or(Error::InvalidArgument)?
            .value;
        let Some((expected, _)) = self.active_http.get(&stream) else {
            // An owner-scoped cancellation may race with an already sent
            // credit; an unrelated late credit must not kill the data socket.
            return Ok(());
        };
        if expected != &owner || credit.bytes_available == 0 {
            return Err(Error::InvalidArgument);
        }
        let Some(semaphore) = self.http_credits.get(&stream) else {
            return Err(Error::InvalidArgument);
        };
        let bytes = credit.bytes_available as usize;
        if bytes > self.maximum_chunk
            || semaphore.available_permits().saturating_add(bytes) > self.maximum_chunk
        {
            return Err(Error::InvalidArgument);
        }
        semaphore.add_permits(bytes);
        Ok(())
    }

    fn cancel_stream(&mut self, cancel: v1::DataStreamCancel) -> Result<(), Error> {
        match cancel.stream.and_then(|stream| stream.owner) {
            Some(v1::data_stream_ref::Owner::TransferUuid(id)) => self.cancel_file(&id),
            Some(v1::data_stream_ref::Owner::Proxy(proxy)) => {
                #[cfg(feature = "http-proxy")]
                {
                    let stream = proxy.stream_uuid.as_ref().map(|id| id.value.clone());
                    let result = cancel_proxy_worker(
                        &mut self.active_http,
                        v1::DataStreamCancel {
                            stream: Some(v1::DataStreamRef {
                                owner: Some(v1::data_stream_ref::Owner::Proxy(proxy)),
                            }),
                            reason: cancel.reason,
                        },
                    );
                    if let Some(stream) = stream {
                        self.http_credits.remove(&stream);
                    }
                    result
                }
                #[cfg(not(feature = "http-proxy"))]
                {
                    let _ = proxy;
                    Err(Error::CapabilityDisabled)
                }
            }
            None => Err(Error::InvalidArgument),
        }
    }

    fn http_finished(
        &mut self,
        event: v1::ProxyEvent,
    ) -> Result<Option<v1::data_envelope::Payload>, Error> {
        let id = event
            .stream_uuid
            .as_ref()
            .ok_or(Error::InvalidArgument)?
            .value
            .clone();
        if !self.active_http.contains_key(&id) {
            return Ok(None);
        }
        if matches!(
            event.event,
            Some(v1::proxy_event::Event::Complete(_) | v1::proxy_event::Event::Failure(_))
        ) {
            self.active_http.remove(&id);
            #[cfg(feature = "http-proxy")]
            self.http_credits.remove(&id);
        }
        Ok(Some(v1::data_envelope::Payload::HttpResponse(event)))
    }
}

/// One auxiliary WSS socket; dropping the object closes only data transport.
/// This does not own the control route, terminal sessions, or any device files.
#[cfg(feature = "wss")]
pub struct DataConnection {
    socket: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    route: v1::RouteFence,
    channel: v1::Uuid,
    admission_nonce: Vec<u8>,
    maximum_streams: usize,
    maximum_chunk: usize,
    file_progress_timeout: Duration,
    proxy_idle_timeout: Duration,
    #[cfg(feature = "http-proxy")]
    http_stream_timeout: Duration,
    allowed_transfers: Vec<v1::Uuid>,
    allowed_uploads: Vec<v1::Uuid>,
}

/// Connect to the existing RDC server authority, never an arbitrary URL
/// supplied by a remote MCP call, and attach using the current control fence.
///
/// # Errors
/// Rejects invalid/expired demands, untrusted TLS or a mismatching Welcome.
#[cfg(feature = "wss")]
pub async fn connect_data(
    control_endpoint: &str,
    credentials: &TlsCredentials,
    route: &v1::RouteFence,
    demand: &v1::DataChannelDemand,
) -> Result<DataConnection, Error> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{Message, protocol::WebSocketConfig};
    let endpoint = auxiliary_endpoint(control_endpoint)?;
    let hello = data_hello(route, demand)?;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|time| u64::try_from(time.as_millis()).ok())
        .ok_or(Error::Unauthenticated)?;
    let deadline =
        tokio::time::Instant::now() + remaining_attach_budget(now_ms, demand.expires_unix_ms)?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME))
        .max_frame_size(Some(MAX_FRAME))
        .write_buffer_size(0)
        .max_write_buffer_size(2 * MAX_FRAME);
    let connector = credentials.wss_connector()?;
    let (mut socket, _) = tokio::time::timeout_at(
        deadline,
        tokio_tungstenite::connect_async_tls_with_config(endpoint, Some(config), true, connector),
    )
    .await
    .map_err(|_| Error::DeadlineExceeded)?
    .map_err(|_| Error::Unauthenticated)?;
    let device_uuid = route.device_uuid.as_ref().ok_or(Error::InvalidArgument)?;
    tokio::time::timeout_at(
        deadline,
        prove_wss(&mut socket, credentials, device_uuid, AuthPurpose::Data),
    )
    .await
    .map_err(|_| Error::DeadlineExceeded)??;
    tokio::time::timeout_at(
        deadline,
        socket.send(Message::Binary(hello.encode_to_vec().into())),
    )
    .await
    .map_err(|_| Error::DeadlineExceeded)?
    .map_err(|_| Error::DeviceUnavailable)?;
    let message = tokio::time::timeout_at(deadline, socket.next())
        .await
        .map_err(|_| Error::DeadlineExceeded)?
        .ok_or(Error::DeviceUnavailable)?
        .map_err(|_| Error::DeviceUnavailable)?;
    let Message::Binary(data) = message else {
        return Err(Error::Unauthenticated);
    };
    let welcome =
        decode_data_envelope(&data, DecodeLimits::default()).map_err(|_| Error::Unauthenticated)?;
    verified_data_welcome(&welcome, &hello, demand)?;
    let Some(v1::data_envelope::Payload::Welcome(accepted)) = welcome.payload else {
        return Err(Error::Unauthenticated);
    };
    Ok(DataConnection {
        socket,
        route: route.clone(),
        channel: demand
            .data_channel_uuid
            .clone()
            .ok_or(Error::InvalidArgument)?,
        admission_nonce: demand.nonce.clone(),
        maximum_streams: accepted.max_streams as usize,
        maximum_chunk: accepted.max_chunk_bytes as usize,
        file_progress_timeout: Duration::from_millis(u64::from(demand.file_progress_timeout_ms)),
        proxy_idle_timeout: Duration::from_millis(u64::from(demand.proxy_idle_timeout_ms)),
        #[cfg(feature = "http-proxy")]
        http_stream_timeout: Duration::from_millis(u64::from(demand.http_stream_timeout_ms)),
        allowed_transfers: demand.transfer_uuids.clone(),
        allowed_uploads: demand.upload_uuids.clone(),
    })
}

#[cfg(feature = "http-proxy")]
fn cancel_proxy_worker(
    active: &mut std::collections::BTreeMap<Vec<u8>, (Vec<u8>, tokio::task::AbortHandle)>,
    cancel: v1::DataStreamCancel,
) -> Result<(), Error> {
    let Some(v1::data_stream_ref::Owner::Proxy(owner)) =
        cancel.stream.and_then(|stream| stream.owner)
    else {
        return Err(Error::InvalidArgument);
    };
    let stream = owner.stream_uuid.ok_or(Error::InvalidArgument)?.value;
    let proxy = owner
        .proxy_session_uuid
        .ok_or(Error::InvalidArgument)?
        .value;
    if let Some((expected, _)) = active.get(&stream)
        && expected != &proxy
    {
        return Err(Error::Unauthenticated);
    }
    // Late cancellation after a completed response is safe to ignore.
    if let Some((_, handle)) = active.remove(&stream) {
        handle.abort();
    }
    Ok(())
}

#[cfg(feature = "wss")]
impl DataConnection {
    /// Receive one server-authorized upload chunk on the current data WSS.
    /// The application must check the byte offset against its pinned file.
    ///
    /// # Errors
    /// Rejects unknown transfer IDs, changed control fences and bad frames.
    pub async fn receive_upload_chunk(&mut self) -> Result<v1::TransferChunk, Error> {
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::Message;
        let frame = tokio::time::timeout(self.file_progress_timeout, async {
            loop {
                match self.socket.next().await {
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    Some(Ok(Message::Binary(data))) => {
                        return decode_data_envelope(&data, DecodeLimits::default())
                            .map_err(|_| Error::InvalidArgument);
                    }
                    _ => return Err(Error::DeviceUnavailable),
                }
            }
        })
        .await
        .map_err(|_| Error::DeadlineExceeded)??;
        if frame.control_fence.as_ref() != Some(&self.route)
            || frame.data_channel_uuid.as_ref() != Some(&self.channel)
        {
            return Err(Error::Unauthenticated);
        }
        let Some(v1::data_envelope::Payload::FileChunk(chunk)) = frame.payload else {
            return Err(Error::InvalidArgument);
        };
        if !chunk
            .transfer_uuid
            .as_ref()
            .is_some_and(|id| self.allowed_uploads.contains(id))
            || chunk.data.len() > self.maximum_chunk
            || (chunk.data.is_empty() && !chunk.eof)
        {
            return Err(Error::InvalidArgument);
        }
        Ok(chunk)
    }

    /// Acknowledge only bytes durably written by the device file adapter.
    ///
    /// # Errors
    /// Rejects unknown transfer IDs, frame encoding and failed sends.
    pub async fn acknowledge_upload(
        &mut self,
        transfer: &v1::Uuid,
        acknowledged_offset: u64,
    ) -> Result<(), Error> {
        use futures_util::SinkExt;
        use tokio_tungstenite::tungstenite::Message;
        if !self.allowed_uploads.contains(transfer) {
            return Err(Error::InvalidArgument);
        }
        let frame = v1::DataEnvelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            data_channel_uuid: Some(self.channel.clone()),
            control_fence: Some(self.route.clone()),
            message_uuid: Some(v1::Uuid {
                value: uuid::Uuid::new_v4().as_bytes().to_vec(),
            }),
            payload: Some(v1::data_envelope::Payload::FileAck(v1::TransferAck {
                transfer_uuid: Some(transfer.clone()),
                acknowledged_offset,
            })),
        };
        validate_data_envelope(&frame, DecodeLimits::default())
            .map_err(|_| Error::InvalidArgument)?;
        tokio::time::timeout(
            Duration::from_secs(5),
            self.socket
                .send(Message::Binary(frame.encode_to_vec().into())),
        )
        .await
        .map_err(|_| Error::DeadlineExceeded)?
        .map_err(|_| Error::DeviceUnavailable)
    }

    /// Send one already admitted transfer chunk on auxiliary WSS and check
    /// its exact monotonic offset acknowledgement before advancing.
    /// This transport ACK is not proof of end-to-end SHA-256 publication.
    ///
    /// # Errors
    /// Rejects unknown transfer UUIDs, oversized chunks, wrong ACKs or
    /// interrupted/malformed data connections.
    pub async fn send_file_chunk(
        &mut self,
        transfer: v1::Uuid,
        offset: u64,
        bytes: Vec<u8>,
        eof: bool,
    ) -> Result<u64, Error> {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;
        if !self.allowed_transfers.contains(&transfer)
            || bytes.len() > self.maximum_chunk
            || (bytes.is_empty() && !eof)
        {
            return Err(Error::InvalidArgument);
        }
        let acknowledged = offset
            .checked_add(bytes.len() as u64)
            .ok_or(Error::InvalidArgument)?;
        let request = v1::DataEnvelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            data_channel_uuid: Some(self.channel.clone()),
            control_fence: Some(self.route.clone()),
            message_uuid: Some(v1::Uuid {
                value: uuid::Uuid::new_v4().as_bytes().to_vec(),
            }),
            payload: Some(v1::data_envelope::Payload::FileChunk(v1::TransferChunk {
                transfer_uuid: Some(transfer.clone()),
                offset,
                data: bytes,
                eof,
            })),
        };
        validate_data_envelope(&request, DecodeLimits::default())
            .map_err(|_| Error::InvalidArgument)?;
        tokio::time::timeout(
            Duration::from_secs(5),
            self.socket
                .send(Message::Binary(request.encode_to_vec().into())),
        )
        .await
        .map_err(|_| Error::DeadlineExceeded)?
        .map_err(|_| Error::DeviceUnavailable)?;
        let response = tokio::time::timeout(self.file_progress_timeout, async {
            loop {
                match self.socket.next().await {
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    Some(Ok(Message::Binary(bytes))) => return Ok(bytes),
                    _ => return Err(Error::DeviceUnavailable),
                }
            }
        })
        .await
        .map_err(|_| Error::DeadlineExceeded)??;
        let frame = decode_data_envelope(&response, DecodeLimits::default())
            .map_err(|_| Error::Unauthenticated)?;
        if frame.data_channel_uuid.as_ref() != Some(&self.channel)
            || frame.control_fence.as_ref() != Some(&self.route)
        {
            return Err(Error::Unauthenticated);
        }
        let Some(v1::data_envelope::Payload::FileAck(ack)) = frame.payload else {
            return Err(Error::InvalidArgument);
        };
        if ack.transfer_uuid.as_ref() != Some(&transfer) || ack.acknowledged_offset != acknowledged
        {
            return Err(Error::InvalidArgument);
        }
        Ok(acknowledged)
    }

    /// Send one bounded, current-route payload without consuming the inbound
    /// stream. The single socket owner serializes file ACKs and HTTP events.
    async fn send_stream_payload(
        &mut self,
        payload: v1::data_envelope::Payload,
    ) -> Result<(), Error> {
        use futures_util::SinkExt;
        use tokio_tungstenite::tungstenite::Message;
        let frame = v1::DataEnvelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            data_channel_uuid: Some(self.channel.clone()),
            control_fence: Some(self.route.clone()),
            message_uuid: Some(v1::Uuid {
                value: uuid::Uuid::new_v4().as_bytes().to_vec(),
            }),
            payload: Some(payload),
        };
        validate_data_envelope(&frame, DecodeLimits::default())
            .map_err(|_| Error::InvalidArgument)?;
        tokio::time::timeout(
            Duration::from_secs(5),
            self.socket
                .send(Message::Binary(frame.encode_to_vec().into())),
        )
        .await
        .map_err(|_| Error::DeadlineExceeded)?
        .map_err(|_| Error::DeviceUnavailable)
    }

    async fn send_optional_payload(
        &mut self,
        payload: Option<v1::data_envelope::Payload>,
    ) -> Result<(), Error> {
        if let Some(payload) = payload {
            self.send_stream_payload(payload).await?;
        }
        Ok(())
    }

    async fn read_stream_frame(&mut self) -> Result<Option<v1::data_envelope::Payload>, Error> {
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::Message;
        loop {
            let Some(next) = self.socket.next().await else {
                return Ok(None);
            };
            let bytes = match next {
                Ok(Message::Ping(_) | Message::Pong(_)) => continue,
                Ok(Message::Close(_)) => return Ok(None),
                Ok(Message::Binary(bytes)) => bytes,
                _ => return Err(Error::DeviceUnavailable),
            };
            let frame = decode_data_envelope(&bytes, DecodeLimits::default())
                .map_err(|_| Error::InvalidArgument)?;
            if frame.control_fence.as_ref() != Some(&self.route)
                || frame.data_channel_uuid.as_ref() != Some(&self.channel)
            {
                return Err(Error::Unauthenticated);
            }
            return frame.payload.ok_or(Error::InvalidArgument).map(Some);
        }
    }

    async fn send_file_output(
        &mut self,
        streams: &StreamMux,
        payload: v1::data_envelope::Payload,
    ) -> Result<(), Error> {
        if let v1::data_envelope::Payload::FileChunk(ref chunk) = payload
            && chunk
                .transfer_uuid
                .as_ref()
                .is_some_and(|id| streams.cancelled_files.contains(&id.value))
        {
            return Ok(());
        }
        self.send_stream_payload(payload).await
    }

    async fn apply_admission(
        &mut self,
        streams: &mut StreamMux,
        update: v1::DataChannelDemand,
    ) -> Result<(), Error> {
        let grants = streams.admit_update(self, update)?;
        for grant in grants {
            self.send_stream_payload(grant).await?;
        }
        Ok(())
    }

    fn refresh_http_idle(
        is_http: bool,
        timer: std::pin::Pin<&mut tokio::time::Sleep>,
        interval: Duration,
    ) {
        if is_http {
            timer.reset(tokio::time::Instant::now() + interval);
        }
    }

    /// Drive bounded, independently addressed file and HTTP streams on the
    /// authenticated auxiliary WebSocket. Exactly one task owns its inbound
    /// frames; independent workers never consume another stream's ACK.
    ///
    /// # Errors
    /// Rejects wrong route/channel, unknown owners and broken transport.
    pub async fn run_streams(
        mut self,
        files: Arc<std::sync::Mutex<crate::files::Files>>,
        proxies: Arc<std::sync::Mutex<crate::http_proxy::ProxyRoutes>>,
        mut updates: mpsc::Receiver<v1::DataChannelDemand>,
    ) -> Result<(), Error> {
        let mut streams = StreamMux::start(&self, files, &proxies);
        let idle = tokio::time::sleep(self.proxy_idle_timeout);
        tokio::pin!(idle);
        loop {
            tokio::select! {
                () = &mut idle, if streams.idle() => return Ok(()),
                update = updates.recv() => {
                    self.apply_admission(
                        &mut streams, update.ok_or(Error::DeviceUnavailable)?
                    ).await?;
                    idle.as_mut().reset(
                        tokio::time::Instant::now() + self.proxy_idle_timeout
                    );
                }
                payload = streams.file_output.recv() => {
                    let payload = payload.ok_or(Error::DeviceUnavailable)?;
                    self.send_file_output(&streams, payload).await?;
                }
                frame = self.read_stream_frame() => {
                    let Some(payload) = frame? else { return Ok(()); };
                    let is_http = matches!(
                        payload,
                        v1::data_envelope::Payload::HttpRequest(_)
                    );
                    streams.accept(payload)?;
                    Self::refresh_http_idle(is_http, idle.as_mut(), self.proxy_idle_timeout);
                }
                result = streams.downloads.join_next(), if !streams.downloads.is_empty() => {
                    streams.download_finished(result.ok_or(Error::Internal)?)?;
                }
                result = streams.uploads.join_next(), if !streams.uploads.is_empty() => {
                    self.send_optional_payload(
                        streams.upload_finished(result.ok_or(Error::Internal)?)?
                    ).await?;
                }
                result = streams.http_workers.join_next(), if !streams.http_workers.is_empty() => {
                    let _ = result;
                }
                event = streams.http_output.recv() => {
                    let event = event.ok_or(Error::DeviceUnavailable)?;
                    if let Some(payload) = streams.http_finished(event)? {
                        self.send_stream_payload(payload).await?;
                        idle.as_mut().reset(
                            tokio::time::Instant::now() + self.proxy_idle_timeout
                        );
                    }
                }
            }
        }
    }

    /// Compile-time disabled variant for a lightweight WSS-only binary.
    ///
    /// # Errors
    /// Always rejects the unavailable proxy implementation.
    #[cfg(not(feature = "http-proxy"))]
    pub fn run_proxy(
        self,
        _routes: std::sync::Arc<std::sync::Mutex<crate::http_proxy::ProxyRoutes>>,
    ) -> std::future::Ready<Result<(), Error>> {
        std::future::ready(Err(Error::CapabilityDisabled))
    }

    /// Send an already locally authorized HTTP response event on the
    /// authenticated data socket, preserving route and frame size bounds.
    ///
    /// # Errors
    /// Reports malformed output, send timeout, or lost connection.
    #[cfg(feature = "http-proxy")]
    async fn send_proxy_response(&mut self, event: v1::ProxyEvent) -> Result<(), Error> {
        use futures_util::SinkExt;
        use tokio_tungstenite::tungstenite::Message;
        let envelope = v1::DataEnvelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            data_channel_uuid: Some(self.channel.clone()),
            control_fence: Some(self.route.clone()),
            message_uuid: Some(v1::Uuid {
                value: uuid::Uuid::new_v4().as_bytes().to_vec(),
            }),
            payload: Some(v1::data_envelope::Payload::HttpResponse(event)),
        };
        validate_data_envelope(&envelope, DecodeLimits::default())
            .map_err(|_| Error::InvalidArgument)?;
        tokio::time::timeout(
            Duration::from_secs(5),
            self.socket
                .send(Message::Binary(envelope.encode_to_vec().into())),
        )
        .await
        .map_err(|_| Error::DeadlineExceeded)?
        .map_err(|_| Error::DeviceUnavailable)
    }

    /// Multiplex bounded local HTTP/MCP responses on the single authenticated
    /// auxiliary WSS. Only an already registered, startup-authorized loopback
    /// route can start a local socket; no remote URL is accepted.
    ///
    /// # Errors
    /// Rejects unknown streams, wrong fences and failed WSS transport.
    #[cfg(feature = "http-proxy")]
    pub async fn run_proxy(
        mut self,
        routes: std::sync::Arc<std::sync::Mutex<crate::http_proxy::ProxyRoutes>>,
    ) -> Result<(), Error> {
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::Message;
        let (results, mut incoming) = mpsc::channel::<v1::ProxyEvent>(4);
        let mut workers = tokio::task::JoinSet::<()>::new();
        let mut active =
            std::collections::BTreeMap::<Vec<u8>, (Vec<u8>, tokio::task::AbortHandle)>::new();
        let timeout = tokio::time::sleep(self.proxy_idle_timeout);
        tokio::pin!(timeout);
        loop {
            tokio::select! {
                // Warm-idle expiration must not evict a still-live HTTP/SSE stream.
                () = &mut timeout, if active.is_empty() => return Ok(()),
                next = self.socket.next() => {
                    match next {
                        Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                        Some(Ok(Message::Binary(bytes))) => {
                            let envelope = decode_data_envelope(&bytes, DecodeLimits::default())
                                .map_err(|_| Error::InvalidArgument)?;
                            if envelope.control_fence.as_ref() != Some(&self.route)
                                || envelope.data_channel_uuid.as_ref() != Some(&self.channel)
                            {
                                return Err(Error::Unauthenticated);
                            }
                            match envelope.payload {
                                Some(v1::data_envelope::Payload::HttpRequest(request)) => {
                                    let id = request.stream_uuid.as_ref()
                                        .ok_or(Error::InvalidArgument)?.value.clone();
                                    let proxy = request.proxy_session_uuid.as_ref()
                                        .ok_or(Error::InvalidArgument)?.value.clone();
                                    if id.len() != 16 || id.iter().all(|byte| *byte == 0)
                                        || active.len() >= 4 || active.contains_key(&id)
                                    {
                                        return Err(Error::ResourceExhausted);
                                    }
                                    let approved = routes.lock().map_err(|_| Error::Internal)?
                                        .approve(&request)?;
                                    let output = results.clone();
                                    let stream_timeout = self.http_stream_timeout;
                                    timeout.as_mut().reset(tokio::time::Instant::now() + self.proxy_idle_timeout);
                                    let task = workers.spawn(async move {
                                        let proxy = request.proxy_session_uuid.clone();
                                        let stream = request.stream_uuid.clone();
                                        if let Err(error) = crate::http_proxy::forward(
                                            approved, request, output.clone(), stream_timeout
                                        ).await {
                                            let _ = output.send(v1::ProxyEvent {
                                                proxy_session_uuid: proxy,
                                                stream_uuid: stream,
                                                event: Some(v1::proxy_event::Event::Failure(
                                                    crate::wire_terminal::failure(error)
                                                )),
                                            }).await;
                                        }
                                    });
                                    active.insert(id, (proxy, task));
                                }
                                Some(v1::data_envelope::Payload::Cancel(cancel)) => {
                                    cancel_proxy_worker(&mut active, cancel)?;
                                }
                                _ => return Err(Error::InvalidArgument),
                            }
                        }
                        Some(Ok(Message::Close(_))) | None => return Ok(()),
                        _ => return Err(Error::DeviceUnavailable),
                    }
                }
                worker = workers.join_next(), if !workers.is_empty() => {
                    let _ = worker;
                }
                event = incoming.recv() => {
                    let Some(event) = event else { return Err(Error::DeviceUnavailable); };
                    let done = matches!(
                        event.event,
                        Some(v1::proxy_event::Event::Complete(_) | v1::proxy_event::Event::Failure(_))
                    );
                    let stream = event.stream_uuid.as_ref()
                        .ok_or(Error::InvalidArgument)?.value.clone();
                    if !active.contains_key(&stream) {
                        // A revoked caller's worker may still have queued
                        // a response before its cancellation was delivered.
                        continue;
                    }
                    self.send_proxy_response(event).await?;
                    timeout.as_mut().reset(tokio::time::Instant::now() + self.proxy_idle_timeout);
                    if done {
                        active.remove(&stream);
                    }
                }
            }
        }
    }

    /// Retain the independent TLS socket until the server closes it or a
    /// bounded idle deadline expires; no unadmitted data operations are sent.
    ///
    /// # Errors
    /// Reports unexpected frames as a transport failure.
    pub async fn idle_until_closed(mut self) -> Result<(), Error> {
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::Message;
        let close = tokio::time::sleep(self.proxy_idle_timeout);
        tokio::pin!(close);
        loop {
            tokio::select! {
                () = &mut close => return Ok(()),
                next = self.socket.next() => match next {
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    Some(Ok(Message::Close(_))) | None => return Ok(()),
                    _ => return Err(Error::InvalidArgument),
                }
            }
        }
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
        sent_results: None,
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
    use tokio_tungstenite::tungstenite::{Message, protocol::WebSocketConfig};
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME))
        .max_frame_size(Some(MAX_FRAME))
        .write_buffer_size(0)
        .max_write_buffer_size(2 * MAX_FRAME);
    let connector = credentials.wss_connector()?;
    let (mut socket, _) = tokio::time::timeout(
        Duration::from_secs(5),
        tokio_tungstenite::connect_async_tls_with_config(address, Some(config), true, connector),
    )
    .await
    .map_err(|_| Error::DeadlineExceeded)?
    .map_err(|error| connection_error(&error))?;
    let device_uuid = match hello.payload.as_ref() {
        Some(v1::envelope::Payload::ClientHello(value)) => {
            value.device_uuid.as_ref().ok_or(Error::InvalidArgument)?
        }
        _ => return Err(Error::InvalidArgument),
    };
    prove_wss(&mut socket, credentials, device_uuid, AuthPurpose::Control).await?;
    socket
        .send(Message::Binary(hello.encode_to_vec().into()))
        .await
        .map_err(|_| Error::DeviceUnavailable)?;
    let (outgoing, mut messages) = mpsc::channel::<Envelope>(QUEUE);
    let (sender, incoming) = mpsc::channel(QUEUE);
    let sent_results = Arc::new(AtomicU64::new(0));
    let sent = Arc::clone(&sent_results);
    let pump = tokio::spawn(async move {
        loop {
            tokio::select! {
                outgoing = messages.recv() => {
                    let Some(outgoing) = outgoing else { break; };
                    let is_result = matches!(&outgoing.payload, Some(v1::envelope::Payload::CommandResult(_)));
                    if socket.send(Message::Binary(outgoing.encode_to_vec().into())).await.is_err() { break; }
                    if is_result { sent.fetch_add(1, Ordering::Relaxed); }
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
        sent_results: Some(sent_results),
        pump,
    })
}

#[cfg(all(test, feature = "wss"))]
mod auxiliary_tests {
    use super::*;
    use rdc_protocol_wire::v1::{DataChannelWelcome, data_envelope};

    fn id(byte: u8) -> v1::Uuid {
        v1::Uuid {
            value: vec![byte; 16],
        }
    }

    fn route() -> v1::RouteFence {
        v1::RouteFence {
            device_uuid: Some(id(1)),
            boot_uuid: Some(id(2)),
            connection_uuid: Some(id(3)),
            server_epoch_uuid: Some(id(4)),
            generation: 1,
        }
    }

    fn demand() -> v1::DataChannelDemand {
        let expiry = std::time::SystemTime::now()
            .checked_add(Duration::from_secs(30))
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|time| u64::try_from(time.as_millis()).ok())
            .unwrap_or(u64::MAX);
        v1::DataChannelDemand {
            data_channel_uuid: Some(id(5)),
            nonce: vec![9; 32],
            expires_unix_ms: expiry,
            max_chunk_bytes: 65_536,
            max_streams: 4,
            transfer_uuids: Vec::new(),
            upload_uuids: Vec::new(),
            proxy_streams: Vec::new(),
            file_progress_timeout_ms: 10_000,
            proxy_idle_timeout_ms: 300_000,
            http_stream_timeout_ms: 300_000,
            close_grace_timeout_ms: 2_000,
        }
    }

    #[test]
    fn derives_only_the_configured_server_data_endpoint() -> Result<(), Error> {
        assert_eq!(
            auxiliary_endpoint("wss://localhost:9032/device/v1/connect")?,
            "wss://localhost:9032/device/v1/data"
        );
        for wrong in [
            "ws://localhost:9032/device/v1/connect",
            "wss://example.com/device/v1/data",
            "wss://x@y/device/v1/connect",
            "wss://localhost:9032/device/v1/connect?redirect=x",
        ] {
            assert!(auxiliary_endpoint(wrong).is_err());
        }
        Ok(())
    }

    #[test]
    fn auxiliary_attach_uses_one_expiring_budget() {
        assert_eq!(
            remaining_attach_budget(2_000, 2_750),
            Ok(Duration::from_millis(750))
        );
        assert_eq!(
            remaining_attach_budget(2_000, 2_000),
            Err(Error::DeadlineExceeded)
        );
        assert_eq!(
            remaining_attach_budget(2_001, 2_000),
            Err(Error::DeadlineExceeded)
        );
        assert_eq!(
            remaining_attach_budget(2_000, 64_000),
            Ok(Duration::from_mins(1))
        );
    }

    #[test]
    fn reject_expired_or_malformed_demand_before_any_tcp_connection() {
        let mut invalid = demand();
        invalid.nonce.truncate(8);
        assert_eq!(data_hello(&route(), &invalid), Err(Error::InvalidArgument));
        let mut expired = demand();
        expired.expires_unix_ms = 1;
        assert_eq!(data_hello(&route(), &expired), Err(Error::DeadlineExceeded));
    }

    #[test]
    fn negotiated_idle_limits_are_checked_before_opening_a_socket() {
        let mut configured = demand();
        configured.file_progress_timeout_ms = 25_000;
        configured.proxy_idle_timeout_ms = 90_000;
        configured.http_stream_timeout_ms = 80_000;
        configured.close_grace_timeout_ms = 1_000;
        assert!(data_hello(&route(), &configured).is_ok());
        for invalid in [
            v1::DataChannelDemand {
                file_progress_timeout_ms: 0,
                ..configured.clone()
            },
            v1::DataChannelDemand {
                proxy_idle_timeout_ms: 3_600_001,
                ..configured.clone()
            },
            v1::DataChannelDemand {
                http_stream_timeout_ms: 0,
                ..configured.clone()
            },
            v1::DataChannelDemand {
                close_grace_timeout_ms: 0,
                ..configured
            },
        ] {
            assert_eq!(data_hello(&route(), &invalid), Err(Error::InvalidArgument));
        }
    }

    #[cfg(feature = "http-proxy")]
    #[tokio::test]
    #[expect(
        clippy::too_many_lines,
        reason = "This integration test validates two live loopback HTTP streams over one WebSocket"
    )]
    async fn active_http_response_survives_short_proxy_warm_idle()
    -> Result<(), Box<dyn std::error::Error>> {
        use futures_util::{SinkExt, StreamExt};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio_tungstenite::tungstenite::Message;

        let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = http_listener.local_addr()?.port();
        let http_worker = tokio::spawn(async move {
            let mut workers = tokio::task::JoinSet::new();
            for _ in 0..2 {
                let (mut socket, _) = http_listener.accept().await?;
                workers.spawn(async move {
                    let mut input = [0_u8; 1024];
                    let received = socket.read(&mut input).await?;
                    if received == 0 {
                        return Err(std::io::Error::other("empty HTTP request"));
                    }
                    if input[..received].windows(5).any(|part| part == b"/slow") {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                    socket
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        )
                        .await?;
                    Ok::<(), std::io::Error>(())
                });
            }
            while let Some(result) = workers.join_next().await {
                result.map_err(std::io::Error::other)??;
            }
            Ok::<(), std::io::Error>(())
        });
        let mut registry = crate::http_proxy::ProxyRoutes::new(true);
        let registered = registry
            .open(&v1::OpenProxy {
                address: v1::LoopbackAddress::Ipv4.into(),
                port: u32::from(port),
                base_path: "/".into(),
            })
            .map_err(|_| "proxy registration rejected")?;
        let proxy = registered.proxy_session_uuid.ok_or("proxy ID missing")?;
        let ws_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = ws_listener.local_addr()?;
        let accept = async {
            let (tcp, _) = ws_listener.accept().await?;
            Ok::<_, Box<dyn std::error::Error>>(tokio_tungstenite::accept_async(tcp).await?)
        };
        let (server, client) = tokio::join!(
            accept,
            tokio_tungstenite::connect_async(format!("ws://{address}"))
        );
        let mut server = server?;
        let (socket, _) = client?;
        let data = DataConnection {
            socket,
            route: route(),
            channel: id(5),
            admission_nonce: vec![9; 32],
            maximum_streams: 4,
            maximum_chunk: 65_536,
            file_progress_timeout: Duration::from_secs(2),
            proxy_idle_timeout: Duration::from_millis(80),
            http_stream_timeout: Duration::from_secs(2),
            allowed_transfers: Vec::new(),
            allowed_uploads: Vec::new(),
        };
        let worker = tokio::spawn(data.run_proxy(Arc::new(std::sync::Mutex::new(registry))));
        let frame = v1::DataEnvelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            data_channel_uuid: Some(id(5)),
            control_fence: Some(route()),
            message_uuid: Some(id(8)),
            payload: Some(v1::data_envelope::Payload::HttpRequest(v1::RequestProxy {
                proxy_session_uuid: Some(proxy),
                stream_uuid: Some(id(9)),
                method: "GET".into(),
                relative_path: "/slow".into(),
                headers: Vec::new(),
                body: Vec::new(),
                end_of_body: true,
                stream_response: false,
            })),
        };
        server
            .send(Message::Binary(frame.encode_to_vec().into()))
            .await?;
        let mut fast = frame;
        fast.message_uuid = Some(id(11));
        if let Some(v1::data_envelope::Payload::HttpRequest(request)) = fast.payload.as_mut() {
            request.stream_uuid = Some(id(10));
            request.relative_path = "/fast".into();
        } else {
            return Err("test constructed a non-HTTP frame".into());
        }
        server
            .send(Message::Binary(fast.encode_to_vec().into()))
            .await?;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        let mut heads = Vec::new();
        while heads.len() < 2 {
            let reply = tokio::time::timeout_at(deadline, server.next())
                .await?
                .ok_or("data channel closed with HTTP requests active")??;
            let Message::Binary(bytes) = reply else {
                return Err("expected HTTP response frame".into());
            };
            let decoded = decode_data_envelope(&bytes, DecodeLimits::default())
                .map_err(|_| "response envelope invalid")?;
            if let Some(v1::data_envelope::Payload::HttpResponse(v1::ProxyEvent {
                stream_uuid: Some(stream),
                event: Some(v1::proxy_event::Event::Head(_)),
                ..
            })) = decoded.payload
            {
                heads.push(stream.value);
            }
        }
        assert_eq!(heads, vec![vec![10; 16], vec![9; 16]]);
        http_worker.await??;
        worker.abort();
        let _ = worker.await;
        Ok(())
    }

    #[cfg(feature = "http-proxy")]
    #[tokio::test]
    #[expect(
        clippy::too_many_lines,
        reason = "End-to-end bounded multiplex fixture covers binary upload, download ACK and HTTP on one socket"
    )]
    async fn one_data_socket_interleaves_download_upload_and_http()
    -> Result<(), Box<dyn std::error::Error>> {
        use futures_util::{SinkExt, StreamExt};
        use sha2::{Digest, Sha256};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio_tungstenite::tungstenite::Message;

        let root = tempfile::tempdir()?;
        let source = vec![42_u8; 65_537];
        std::fs::write(root.path().join("source.bin"), &source)?;
        let late_source = b"joined-after-attach";
        std::fs::write(root.path().join("late.bin"), late_source)?;
        let mut store = crate::files::Files::open(root.path()).map_err(|e| format!("{e:?}"))?;
        let (download, _, _) = store
            .begin_download("source.bin")
            .map_err(|e| format!("{e:?}"))?;
        let (late_download, _, _) = store
            .begin_download("late.bin")
            .map_err(|e| format!("{e:?}"))?;
        let upload_bytes = b"from-server";
        let upload = store
            .begin_upload(
                "destination.bin",
                upload_bytes.len() as u64,
                Sha256::digest(upload_bytes).into(),
                false,
            )
            .map_err(|e| format!("{e:?}"))?;
        let download_id = v1::Uuid {
            value: download.bytes().to_vec(),
        };
        let upload_id = v1::Uuid {
            value: upload.bytes().to_vec(),
        };
        let late_id = v1::Uuid {
            value: late_download.bytes().to_vec(),
        };
        let files = std::sync::Arc::new(std::sync::Mutex::new(store));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let http_worker = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await?;
            let mut request = [0_u8; 1024];
            let received = socket.read(&mut request).await?;
            assert!(received > 0);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await?;
            Ok::<(), std::io::Error>(())
        });

        let mut registry = crate::http_proxy::ProxyRoutes::new(true);
        let proxy = registry
            .open(&v1::OpenProxy {
                address: v1::LoopbackAddress::Ipv4.into(),
                port: u32::from(port),
                base_path: "/".into(),
            })
            .map_err(|e| format!("{e:?}"))?
            .proxy_session_uuid
            .ok_or("no proxy ID")?;
        let sockets = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = sockets.local_addr()?;
        let accept = async {
            let (tcp, _) = sockets.accept().await?;
            Ok::<_, Box<dyn std::error::Error>>(tokio_tungstenite::accept_async(tcp).await?)
        };
        let (server, client) = tokio::join!(
            accept,
            tokio_tungstenite::connect_async(format!("ws://{address}"))
        );
        let mut server = server?;
        let (socket, _) = client?;
        let data = DataConnection {
            socket,
            route: route(),
            channel: id(5),
            admission_nonce: vec![9; 32],
            maximum_streams: 4,
            maximum_chunk: 65_536,
            file_progress_timeout: Duration::from_secs(2),
            proxy_idle_timeout: Duration::from_secs(2),
            http_stream_timeout: Duration::from_secs(2),
            allowed_transfers: vec![download_id.clone()],
            allowed_uploads: Vec::new(),
        };
        let (updates, accepted_updates) = mpsc::channel(4);
        let worker = tokio::spawn(data.run_streams(
            std::sync::Arc::clone(&files),
            std::sync::Arc::new(std::sync::Mutex::new(registry)),
            accepted_updates,
        ));
        let make_frame = |payload| v1::DataEnvelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            data_channel_uuid: Some(id(5)),
            control_fence: Some(route()),
            message_uuid: Some(v1::Uuid {
                value: uuid::Uuid::new_v4().as_bytes().to_vec(),
            }),
            payload: Some(payload),
        };
        let http = v1::RequestProxy {
            proxy_session_uuid: Some(proxy.clone()),
            stream_uuid: Some(id(9)),
            method: "GET".into(),
            relative_path: "/health".into(),
            headers: Vec::new(),
            body: Vec::new(),
            end_of_body: true,
            stream_response: true,
        };
        server
            .send(Message::Binary(
                make_frame(v1::data_envelope::Payload::HttpRequest(http))
                    .encode_to_vec()
                    .into(),
            ))
            .await?;
        let mut added = demand();
        added.transfer_uuids = vec![download_id.clone(), late_id.clone()];
        added.upload_uuids = vec![upload_id.clone()];
        added.file_progress_timeout_ms = 2_000;
        added.proxy_idle_timeout_ms = 2_000;
        added.http_stream_timeout_ms = 2_000;
        updates.send(added).await?;
        let mut late_bytes = Vec::new();
        let mut finished_late = false;
        let mut downloaded = Vec::new();
        let mut first_ack = None;
        let mut http_head = false;
        let mut http_done = false;
        let mut http_bytes = Vec::new();
        let mut upload_ack = false;
        let mut granted_upload = false;
        let mut completed_download = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !http_done || !upload_ack || !completed_download || !finished_late {
            let response = tokio::time::timeout_at(deadline, server.next())
                .await?
                .ok_or("data WSS closed before all streams finished")??;
            let Message::Binary(bytes) = response else {
                return Err("expected multiplexed binary data frame".into());
            };
            let event = decode_data_envelope(&bytes, DecodeLimits::default())
                .map_err(|e| format!("{e:?}"))?;
            match event.payload.ok_or("empty data payload")? {
                v1::data_envelope::Payload::FileChunk(chunk) => {
                    let id = chunk.transfer_uuid.ok_or("no transfer")?;
                    let target = if id == download_id {
                        &mut downloaded
                    } else if id == late_id {
                        &mut late_bytes
                    } else {
                        return Err("unadmitted download".into());
                    };
                    assert_eq!(usize::try_from(chunk.offset)?, target.len());
                    target.extend_from_slice(&chunk.data);
                    let ack = make_frame(v1::data_envelope::Payload::FileAck(v1::TransferAck {
                        transfer_uuid: Some(id.clone()),
                        acknowledged_offset: target.len() as u64,
                    }));
                    if id == download_id && !http_head && first_ack.is_none() {
                        first_ack = Some(ack);
                    } else {
                        server
                            .send(Message::Binary(ack.encode_to_vec().into()))
                            .await?;
                    }
                    if id == late_id {
                        finished_late = chunk.eof;
                    } else {
                        completed_download = chunk.eof;
                    }
                }
                v1::data_envelope::Payload::Credit(credit) => {
                    assert!(!granted_upload, "duplicate upload admission");
                    assert_eq!(
                        credit.stream,
                        Some(v1::DataStreamRef {
                            owner: Some(v1::data_stream_ref::Owner::TransferUuid(
                                upload_id.clone()
                            )),
                        })
                    );
                    assert_eq!(credit.bytes_available, 65_536);
                    granted_upload = true;
                    server
                        .send(Message::Binary(
                            make_frame(v1::data_envelope::Payload::FileChunk(v1::TransferChunk {
                                transfer_uuid: Some(upload_id.clone()),
                                offset: 0,
                                data: upload_bytes.to_vec(),
                                eof: true,
                            }))
                            .encode_to_vec()
                            .into(),
                        ))
                        .await?;
                }
                v1::data_envelope::Payload::FileAck(ack) => {
                    assert!(granted_upload, "ACK before upload admission");
                    assert_eq!(ack.transfer_uuid, Some(upload_id.clone()));
                    assert_eq!(ack.acknowledged_offset, upload_bytes.len() as u64);
                    upload_ack = true;
                }
                v1::data_envelope::Payload::HttpResponse(event) => match event.event {
                    Some(v1::proxy_event::Event::Head(_)) => {
                        http_head = true;
                        let credit = v1::DataStreamCredit {
                            stream: Some(v1::DataStreamRef {
                                owner: Some(v1::data_stream_ref::Owner::Proxy(
                                    v1::ProxyStreamRef {
                                        proxy_session_uuid: Some(proxy.clone()),
                                        stream_uuid: Some(id(9)),
                                    },
                                )),
                            }),
                            bytes_available: 65_536,
                        };
                        server
                            .send(Message::Binary(
                                make_frame(v1::data_envelope::Payload::Credit(credit))
                                    .encode_to_vec()
                                    .into(),
                            ))
                            .await?;
                        if let Some(ack) = first_ack.take() {
                            server
                                .send(Message::Binary(ack.encode_to_vec().into()))
                                .await?;
                        }
                    }
                    Some(v1::proxy_event::Event::Body(chunk)) => {
                        assert!(http_head, "HTTP bytes preceded HEAD");
                        assert_eq!(usize::try_from(chunk.offset)?, http_bytes.len());
                        http_bytes.extend_from_slice(&chunk.data);
                    }
                    Some(v1::proxy_event::Event::Complete(_)) => http_done = true,
                    _ => return Err("unexpected HTTP stream result".into()),
                },
                _ => return Err("unexpected data payload".into()),
            }
        }
        assert_eq!(downloaded, source);
        assert_eq!(late_bytes, late_source);
        assert_eq!(http_bytes, b"ok");
        {
            let mut store = files.lock().map_err(|_| "poisoned test files")?;
            store
                .complete_upload(upload)
                .map_err(|e| format!("{e:?}"))?;
        }
        assert_eq!(
            std::fs::read(root.path().join("destination.bin"))?,
            upload_bytes
        );
        http_worker.await??;
        worker.abort();
        let _ = worker.await;
        Ok(())
    }

    #[cfg(feature = "http-proxy")]
    #[tokio::test]
    #[expect(
        clippy::too_many_lines,
        reason = "Real WSS/file/HTTP cancellation isolation fixture keeps both owners observable"
    )]
    async fn cancel_one_download_keeps_http_alive_on_same_socket()
    -> Result<(), Box<dyn std::error::Error>> {
        use futures_util::{SinkExt, StreamExt};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio_tungstenite::tungstenite::Message;

        let root = tempfile::tempdir()?;
        std::fs::write(root.path().join("cancel.bin"), vec![42_u8; 65_537])?;
        let mut store = crate::files::Files::open(root.path()).map_err(|e| format!("{e:?}"))?;
        let (transfer, _, _) = store
            .begin_download("cancel.bin")
            .map_err(|e| format!("{e:?}"))?;
        let transfer_id = v1::Uuid {
            value: transfer.bytes().to_vec(),
        };
        let store = Arc::new(std::sync::Mutex::new(store));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let http_worker = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await?;
            let mut input = [0_u8; 1024];
            assert!(socket.read(&mut input).await? > 0);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                .await?;
            Ok::<(), std::io::Error>(())
        });
        let mut routes = crate::http_proxy::ProxyRoutes::new(true);
        let proxy = routes
            .open(&v1::OpenProxy {
                address: v1::LoopbackAddress::Ipv4.into(),
                port: u32::from(port),
                base_path: "/".into(),
            })
            .map_err(|e| format!("{e:?}"))?
            .proxy_session_uuid
            .ok_or("proxy missing")?;
        let sockets = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = sockets.local_addr()?;
        let accept = async {
            let (tcp, _) = sockets.accept().await?;
            Ok::<_, Box<dyn std::error::Error>>(tokio_tungstenite::accept_async(tcp).await?)
        };
        let (server, client) = tokio::join!(
            accept,
            tokio_tungstenite::connect_async(format!("ws://{address}"))
        );
        let mut server = server?;
        let (socket, _) = client?;
        let data = DataConnection {
            socket,
            route: route(),
            channel: id(5),
            admission_nonce: vec![9; 32],
            maximum_streams: 4,
            maximum_chunk: 65_536,
            file_progress_timeout: Duration::from_secs(2),
            proxy_idle_timeout: Duration::from_secs(2),
            http_stream_timeout: Duration::from_secs(2),
            allowed_transfers: vec![transfer_id.clone()],
            allowed_uploads: Vec::new(),
        };
        let (_update_tx, updates) = mpsc::channel(4);
        let worker = tokio::spawn(data.run_streams(
            Arc::clone(&store),
            Arc::new(std::sync::Mutex::new(routes)),
            updates,
        ));
        let make = |payload| v1::DataEnvelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            data_channel_uuid: Some(id(5)),
            control_fence: Some(route()),
            message_uuid: Some(v1::Uuid {
                value: uuid::Uuid::new_v4().as_bytes().to_vec(),
            }),
            payload: Some(payload),
        };
        let first = tokio::time::timeout(Duration::from_secs(2), server.next())
            .await?
            .ok_or("missing initial file frame")??;
        let Message::Binary(bytes) = first else {
            return Err("expected initial download".into());
        };
        let first =
            decode_data_envelope(&bytes, DecodeLimits::default()).map_err(|e| format!("{e:?}"))?;
        assert!(matches!(
            first.payload,
            Some(v1::data_envelope::Payload::FileChunk(v1::TransferChunk {
                eof: false,
                ..
            }))
        ));
        server
            .send(Message::Binary(
                make(v1::data_envelope::Payload::Cancel(v1::DataStreamCancel {
                    stream: Some(v1::DataStreamRef {
                        owner: Some(v1::data_stream_ref::Owner::TransferUuid(
                            transfer_id.clone(),
                        )),
                    }),
                    reason: v1::ErrorCode::Cancelled.into(),
                }))
                .encode_to_vec()
                .into(),
            ))
            .await?;
        server
            .send(Message::Binary(
                make(v1::data_envelope::Payload::HttpRequest(v1::RequestProxy {
                    proxy_session_uuid: Some(proxy),
                    stream_uuid: Some(id(8)),
                    method: "GET".into(),
                    relative_path: "/health".into(),
                    headers: Vec::new(),
                    body: Vec::new(),
                    end_of_body: true,
                    stream_response: false,
                }))
                .encode_to_vec()
                .into(),
            ))
            .await?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        let mut got_head = false;
        while !got_head {
            let frame = tokio::time::timeout_at(deadline, server.next())
                .await?
                .ok_or("cancelled transfer disconnected HTTP")??;
            let Message::Binary(bytes) = frame else {
                return Err("unexpected close".into());
            };
            let reply = decode_data_envelope(&bytes, DecodeLimits::default())
                .map_err(|e| format!("{e:?}"))?;
            if let Some(v1::data_envelope::Payload::HttpResponse(v1::ProxyEvent {
                event: Some(v1::proxy_event::Event::Head(_)),
                ..
            })) = reply.payload
            {
                got_head = true;
            }
        }
        http_worker.await??;
        worker.abort();
        let _ = worker.await;
        Ok(())
    }

    #[test]
    fn welcome_is_accepted_only_for_the_original_authenticated_control_fence() -> Result<(), Error>
    {
        let demand = demand();
        let hello = data_hello(&route(), &demand)?;
        let welcome = v1::DataEnvelope {
            version: hello.version,
            data_channel_uuid: hello.data_channel_uuid.clone(),
            control_fence: hello.control_fence.clone(),
            message_uuid: Some(id(7)),
            payload: Some(data_envelope::Payload::Welcome(DataChannelWelcome {
                max_chunk_bytes: 65_536,
                max_streams: 4,
            })),
        };
        assert_eq!(verified_data_welcome(&welcome, &hello, &demand), Ok(()));
        let mut wrong = welcome.clone();
        wrong
            .control_fence
            .as_mut()
            .ok_or(Error::InvalidArgument)?
            .generation = 2;
        assert_eq!(
            verified_data_welcome(&wrong, &hello, &demand),
            Err(Error::Unauthenticated)
        );
        let mut larger = welcome;
        larger.payload = Some(data_envelope::Payload::Welcome(DataChannelWelcome {
            max_chunk_bytes: 131_072,
            max_streams: 4,
        }));
        assert_eq!(
            verified_data_welcome(&larger, &hello, &demand),
            Err(Error::InvalidArgument)
        );
        Ok(())
    }
}

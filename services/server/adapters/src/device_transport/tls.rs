//! TLS1.3-only acceptance; identity is derived from the verified peer leaf.
use super::TransportError;
use axum::serve::Listener;
use rdc_server_application::routing::VerifiedDevice;
use rdc_server_domain::{DeviceUuid, KeyFingerprint};
use rustls::{RootCertStore, ServerConfig, pki_types::CertificateDer};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Cursor},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};
use x509_parser::{
    extensions::GeneralName,
    prelude::{FromDer, X509Certificate},
};

/// Build explicit TLS1.3 mutual authentication from operator-controlled material.
///
/// # Errors
/// Rejects oversized, invalid, empty or incompatible CA/certificate/key material.
pub fn tls_config_from_pem(
    ca: &[u8],
    certificate: &[u8],
    key: &[u8],
    alpn: &[u8],
) -> Result<Arc<ServerConfig>, TransportError> {
    if [ca.len(), certificate.len(), key.len()]
        .into_iter()
        .any(|size| size > 65_536)
    {
        return Err(TransportError::Unauthenticated);
    }
    let mut roots = RootCertStore::empty();
    for root in rustls_pemfile::certs(&mut Cursor::new(ca)) {
        roots
            .add(root.map_err(|_| TransportError::Unauthenticated)?)
            .map_err(|_| TransportError::Unauthenticated)?;
    }
    if roots.is_empty() {
        return Err(TransportError::Unauthenticated);
    }
    let chain = rustls_pemfile::certs(&mut Cursor::new(certificate))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| TransportError::Unauthenticated)?;
    let key = rustls_pemfile::private_key(&mut Cursor::new(key))
        .map_err(|_| TransportError::Unauthenticated)?
        .ok_or(TransportError::Unauthenticated)?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
        Arc::new(roots),
        provider.clone(),
    )
    .build()
    .map_err(|_| TransportError::Unauthenticated)?;
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|_| TransportError::Unauthenticated)?
        .with_client_cert_verifier(verifier)
        .with_single_cert(chain, key)
        .map_err(|_| TransportError::Unauthenticated)?;
    config.alpn_protocols = vec![alpn.to_vec()];
    Ok(Arc::new(config))
}

/// Identity facts are available only after the maintained TLS verifier succeeded.
#[derive(Clone, Copy, Debug)]
pub(super) struct PeerIdentity(pub VerifiedDevice);

fn identity(leaf: &CertificateDer<'_>) -> Result<PeerIdentity, TransportError> {
    let (rest, certificate) =
        X509Certificate::from_der(leaf.as_ref()).map_err(|_| TransportError::Unauthenticated)?;
    if !rest.is_empty() || !certificate.validity().is_valid() {
        return Err(TransportError::Unauthenticated);
    }
    let key = certificate.public_key();
    let curve = key
        .algorithm
        .parameters
        .as_ref()
        .and_then(|value| value.as_oid().ok());
    if key.algorithm.algorithm.to_id_string() != "1.2.840.10045.2.1"
        || curve.is_none_or(|value| value.to_id_string() != "1.2.840.10045.3.1.7")
    {
        return Err(TransportError::Unauthenticated);
    }
    let eku = certificate
        .extended_key_usage()
        .map_err(|_| TransportError::Unauthenticated)?
        .ok_or(TransportError::Unauthenticated)?
        .value;
    if !eku.client_auth
        || eku.any
        || eku.server_auth
        || eku.code_signing
        || eku.email_protection
        || eku.time_stamping
        || eku.ocsp_signing
        || !eku.other.is_empty()
    {
        return Err(TransportError::Unauthenticated);
    }
    let san = certificate
        .subject_alternative_name()
        .map_err(|_| TransportError::Unauthenticated)?
        .ok_or(TransportError::Unauthenticated)?;
    let mut uris = san.value.general_names.iter().filter_map(|name| {
        if let GeneralName::URI(uri) = name {
            Some(*uri)
        } else {
            None
        }
    });
    let uri = uris.next().ok_or(TransportError::Unauthenticated)?;
    if uris.next().is_some() {
        return Err(TransportError::Unauthenticated);
    }
    let text = uri
        .strip_prefix("urn:rdc:device:")
        .ok_or(TransportError::Unauthenticated)?;
    let uuid = uuid::Uuid::parse_str(text).map_err(|_| TransportError::Unauthenticated)?;
    if uuid.to_string() != text {
        return Err(TransportError::Unauthenticated);
    }
    let device_uuid = DeviceUuid::new(uuid).map_err(|_| TransportError::Unauthenticated)?;
    let expires_unix_ms = u64::try_from(certificate.validity().not_after.timestamp())
        .ok()
        .and_then(|value| value.checked_mul(1000))
        .ok_or(TransportError::Unauthenticated)?;
    Ok(PeerIdentity(VerifiedDevice {
        device_uuid,
        key: KeyFingerprint::new(Sha256::digest(key.raw).into()),
        expires_unix_ms,
    }))
}

pub(super) struct PeerIo {
    stream: TlsStream<TcpStream>,
    identity: PeerIdentity,
}
impl tonic::transport::server::Connected for PeerIo {
    type ConnectInfo = PeerIdentity;
    fn connect_info(&self) -> Self::ConnectInfo {
        self.identity
    }
}
impl AsyncRead for PeerIo {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_read(cx, buffer)
    }
}
impl AsyncWrite for PeerIo {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().stream).poll_write(cx, buffer)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }
}

pub(super) struct TlsListener {
    listener: TcpListener,
    acceptor: TlsAcceptor,
}
impl TlsListener {
    pub(super) fn new(listener: TcpListener, config: Arc<ServerConfig>) -> Self {
        Self {
            listener,
            acceptor: TlsAcceptor::from(config),
        }
    }
}
impl Listener for TlsListener {
    type Io = PeerIo;
    type Addr = PeerIdentity;
    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let Ok((tcp, _)) = self.listener.accept().await else {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            };
            let Ok(Ok(stream)) =
                tokio::time::timeout(Duration::from_secs(5), self.acceptor.accept(tcp)).await
            else {
                continue;
            };
            if stream.get_ref().1.protocol_version() != Some(rustls::ProtocolVersion::TLSv1_3) {
                continue;
            }
            let Some(leaf) = stream
                .get_ref()
                .1
                .peer_certificates()
                .and_then(|chain| chain.first())
            else {
                continue;
            };
            let Ok(peer) = identity(leaf) else {
                continue;
            };
            return (
                PeerIo {
                    stream,
                    identity: peer,
                },
                peer,
            );
        }
    }
    fn local_addr(&self) -> io::Result<Self::Addr> {
        Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            "listener has no peer identity",
        ))
    }
}
impl axum::extract::connect_info::Connected<axum::serve::IncomingStream<'_, TlsListener>>
    for PeerIdentity
{
    fn connect_info(stream: axum::serve::IncomingStream<'_, TlsListener>) -> Self {
        *stream.remote_addr()
    }
}

//! Shared synthetic HTTPS provider fixture; never uses real credentials.
use openidconnect::reqwest;
use std::{sync::Arc, time::Duration};

// Real TLS and SDK code exchange against a synthetic provider. All keys, codes,
// users and cookies are confined to this test, not a production identity system.
pub(crate) struct HttpsFixture {
    listener: tokio::net::TcpListener,
    acceptor: tokio_rustls::TlsAcceptor,
    pub(crate) client: reqwest::Client,
    pub(crate) issuer: String,
}
impl HttpsFixture {
    pub(crate) async fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let issuer = format!("https://{}", listener.local_addr()?);
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()])?;
        let tls = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into(),
        )?;
        let client = reqwest::Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .add_root_certificate(reqwest::Certificate::from_der(cert.der().as_ref())?)
            .timeout(Duration::from_secs(5))
            .build()?;
        Ok(Self {
            listener,
            acceptor: tokio_rustls::TlsAcceptor::from(Arc::new(tls)),
            client,
            issuer,
        })
    }

    pub(crate) fn serve_once(
        self,
        provider: axum::Router,
    ) -> tokio::task::JoinHandle<Result<(), String>> {
        tokio::spawn(async move {
            let serve = async move {
                let (socket, _) = self.listener.accept().await.map_err(|e| e.to_string())?;
                let tls = self
                    .acceptor
                    .accept(socket)
                    .await
                    .map_err(|e| e.to_string())?;
                let builder = hyper_util::server::conn::auto::Builder::new(
                    hyper_util::rt::TokioExecutor::new(),
                );
                builder
                    .serve_connection(
                        hyper_util::rt::TokioIo::new(tls),
                        hyper_util::service::TowerToHyperService::new(provider),
                    )
                    .await
                    .map_err(|e| e.to_string())
            };
            tokio::time::timeout(Duration::from_secs(10), serve)
                .await
                .map_err(|_| "fixture HTTPS exchange timed out".to_owned())?
        })
    }
}

//! First-run enrollment over the existing TLS and P-256 proof boundary.
use super::{TlsCredentials, TransportKind, prove_wss, validate_endpoint};
use crate::{system_info, wire};
use futures_util::{SinkExt, StreamExt};
use prost::Message as _;
use rdc_protocol_wire::auth::AuthPurpose;
use remote_device_commander_domain::{DeviceUuid, Error};
use std::time::Duration;
use tokio_tungstenite::tungstenite::{Message, protocol::WebSocketConfig};
use wire::{DevicePairingReply, DevicePairingStatus};

/// User-facing pairing failure classes without credentials or raw transport errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairingError {
    /// This server does not implement the pairing endpoint.
    Unsupported,
    /// Browser enrollment is disabled on this server.
    Disabled,
    /// Key, existing registry identity or request was rejected.
    Rejected,
    /// The one-time pairing request expired.
    Expired,
    /// Another live pairing exists or the bounded store is full.
    Busy,
    /// Secure connection or protocol failed.
    Transport(Error),
}

/// One-time confirmation link to display only on the local console.
pub struct Offer {
    /// Same-origin confirmation URL, derived locally from the selected RDC server.
    pub url: String,
    /// Same one-time verification code for manual entry, local console only.
    pub code: String,
    /// Remaining bounded approval period in seconds.
    pub expires_seconds: u32,
}

fn request(
    credentials: &TlsCredentials,
    device: DeviceUuid,
) -> Result<wire::DevicePairingRequest, Error> {
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(credentials.key.secret_der());
    let pair = rcgen::KeyPair::from_pkcs8_der_and_sign_algo(&key, &rcgen::PKCS_ECDSA_P256_SHA256)
        .map_err(|_| Error::Unauthenticated)?;
    let mut params = rcgen::CertificateParams::default();
    params.distinguished_name.push(
        rcgen::DnType::CommonName,
        uuid::Uuid::from_bytes(device.bytes()).to_string(),
    );
    let csr = params
        .serialize_request(&pair)
        .map_err(|_| Error::Internal)?;
    Ok(system_info::pairing_request(csr.der().as_ref().to_vec()))
}

fn pairing_addresses(address: &str) -> Result<(String, String), Error> {
    validate_endpoint(TransportKind::Wss, address)?;
    let origin = address
        .strip_suffix("/device/v1/connect")
        .ok_or(Error::InvalidArgument)?;
    let browser = origin
        .strip_prefix("wss://")
        .ok_or(Error::InvalidArgument)?;
    Ok((
        format!("{origin}/device/v1/pair"),
        format!("https://{browser}"),
    ))
}

fn status(reply: &DevicePairingReply) -> Result<DevicePairingStatus, PairingError> {
    DevicePairingStatus::try_from(reply.status)
        .map_err(|_| PairingError::Transport(Error::InvalidArgument))
}

fn final_result(reply: &DevicePairingReply, temporary: bool) -> Result<(), PairingError> {
    if reply.pairing_uuid.is_some()
        || !reply.verification_code.is_empty()
        || reply.expires_seconds != 0
    {
        return Err(PairingError::Transport(Error::InvalidArgument));
    }
    match status(reply)? {
        DevicePairingStatus::Approved if reply.temporary == temporary => Ok(()),
        DevicePairingStatus::Approved => Err(PairingError::Unsupported),
        DevicePairingStatus::Rejected => Err(PairingError::Rejected),
        DevicePairingStatus::Expired => Err(PairingError::Expired),
        DevicePairingStatus::Disabled => Err(PairingError::Disabled),
        DevicePairingStatus::Busy => Err(PairingError::Busy),
        _ => Err(PairingError::Transport(Error::DeviceUnavailable)),
    }
}

fn offer(reply: &DevicePairingReply, origin: &str) -> Result<Offer, PairingError> {
    let invalid = PairingError::Transport(Error::InvalidArgument);
    let id = uuid::Uuid::from_slice(&reply.pairing_uuid.as_ref().ok_or(invalid)?.value)
        .map_err(|_| invalid)?;
    if id.is_nil()
        || reply.verification_code.len() != 10
        || !reply
            .verification_code
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
        || !(1..=600).contains(&reply.expires_seconds)
    {
        return Err(invalid);
    }
    Ok(Offer {
        url: format!(
            "{origin}/devices?pairing={id}#confirm={}",
            reply.verification_code
        ),
        code: reply.verification_code.clone(),
        expires_seconds: reply.expires_seconds,
    })
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn receive(
    socket: &mut Socket,
    timeout: Duration,
) -> Result<DevicePairingReply, PairingError> {
    tokio::time::timeout(timeout, async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Binary(bytes))) if bytes.len() <= 512 => {
                    return DevicePairingReply::decode(bytes)
                        .map_err(|_| PairingError::Transport(Error::InvalidArgument));
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {
                    socket
                        .flush()
                        .await
                        .map_err(|_| PairingError::Transport(Error::DeviceUnavailable))?;
                }
                _ => return Err(PairingError::Transport(Error::DeviceUnavailable)),
            }
        }
    })
    .await
    .map_err(|_| PairingError::Expired)?
}

/// Check existing registration or wait for explicit browser confirmation.
/// The only accepted browser URL is constructed from the verified server origin.
///
/// # Errors
/// Returns a distinct denial, expiry, unsupported or transport failure; never grants access locally.
pub async fn pair(
    address: &str,
    credentials: &TlsCredentials,
    device: DeviceUuid,
    relink: bool,
    temporary: bool,
    saved_csr: Option<&[u8]>,
    display: impl FnOnce(Offer),
) -> Result<(), PairingError> {
    let wrap = PairingError::Transport;
    let (endpoint, origin) = pairing_addresses(address).map_err(wrap)?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(512))
        .max_frame_size(Some(512))
        .write_buffer_size(0)
        .max_write_buffer_size(32_768);
    let connector = credentials.wss_connector().map_err(wrap)?;
    let (mut socket, _) = tokio::time::timeout(
        Duration::from_secs(8),
        tokio_tungstenite::connect_async_tls_with_config(&endpoint, Some(config), true, connector),
    ).await.map_err(|_| wrap(Error::DeadlineExceeded))?
    .map_err(|error| {
        if matches!(&error, tokio_tungstenite::tungstenite::Error::Http(response) if response.status().as_u16() == 404) {
            PairingError::Unsupported
        } else {
            wrap(super::connection_error(&error))
        }
    })?;
    let id = wire::Uuid {
        value: device.bytes().to_vec(),
    };
    prove_wss(&mut socket, credentials, &id, AuthPurpose::Pairing)
        .await
        .map_err(wrap)?;
    let mut request = match saved_csr {
        Some(csr) => system_info::pairing_request(csr.to_vec()),
        None => request(credentials, device).map_err(wrap)?,
    };
    request.relink = relink;
    request.temporary = temporary;
    tokio::time::timeout(
        Duration::from_secs(5),
        socket.send(Message::Binary(request.encode_to_vec().into())),
    )
    .await
    .map_err(|_| wrap(Error::DeadlineExceeded))?
    .map_err(|_| wrap(Error::DeviceUnavailable))?;
    let first = receive(&mut socket, Duration::from_secs(8)).await?;
    if status(&first)? != DevicePairingStatus::Pending {
        return final_result(&first, temporary);
    }
    // Old servers ignore the additive request flag; never show a code for
    // permanent approval when the operator requested temporary authority.
    if first.temporary != temporary {
        return Err(PairingError::Unsupported);
    }
    let offer = offer(&first, &origin)?;
    let budget = Duration::from_secs(u64::from(offer.expires_seconds) + 2);
    display(offer);
    final_result(&receive(&mut socket, budget).await?, temporary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmation_link_uses_only_a_valid_fragment() -> Result<(), PairingError> {
        let mut reply = DevicePairingReply {
            pairing_uuid: Some(wire::Uuid { value: vec![1; 16] }),
            verification_code: "0123456789".into(),
            expires_seconds: 600,
            ..Default::default()
        };
        let link = offer(&reply, "https://fixture.invalid")?;
        assert_eq!(
            link.url,
            "https://fixture.invalid/devices?pairing=01010101-0101-0101-0101-010101010101#confirm=0123456789"
        );
        assert_eq!(link.code, "0123456789");
        reply.verification_code = "bad&value!".into();
        assert!(offer(&reply, "https://fixture.invalid").is_err());
        Ok(())
    }

    #[test]
    fn only_the_configured_origin_can_be_used_for_pairing() {
        assert_eq!(
            pairing_addresses("wss://fixture.invalid/device/v1/connect"),
            Ok((
                "wss://fixture.invalid/device/v1/pair".into(),
                "https://fixture.invalid".into()
            ))
        );
        assert!(pairing_addresses("ws://fixture.invalid/device/v1/connect").is_err());
    }
}

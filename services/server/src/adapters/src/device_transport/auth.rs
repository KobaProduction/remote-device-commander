//! Per-socket P-256 proof of possession after Coolify terminates HTTPS.
//! Never trust forwarded certificate, UUID, Origin or proxy identity headers.
use super::{TransportError, TransportState};
use axum::extract::ws::{Message, WebSocket};
use prost::Message as _;
use rdc_protocol_wire::{
    auth::{AuthPurpose, CHALLENGE_BYTES, p256_point, proof_message},
    v1,
};
use rdc_server_application::routing::VerifiedDevice;
use rdc_server_domain::{DeviceUuid, KeyFingerprint};
use ring::{
    rand::{SecureRandom as _, SystemRandom},
    signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey},
};
use sha2::{Digest as _, Sha256};
use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Semaphore;

pub(super) const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
const PROOF_LIMIT: usize = 512;
const PROOF_SESSION_LIFETIME_MS: u64 = 24 * 60 * 60 * 1000;

/// Reject excess simultaneously unauthenticated WSS sockets.
pub(super) type AuthBudget = Arc<Semaphore>;

/// Prove possession of the exact key approved for this device.
/// No route or data admission occurs before verification.
pub(super) async fn authenticate(
    socket: &mut WebSocket,
    state: &TransportState,
    budget: &AuthBudget,
    purpose: AuthPurpose,
) -> Result<VerifiedDevice, TransportError> {
    let _permit = budget
        .clone()
        .try_acquire_owned()
        .map_err(|_| TransportError::Unavailable)?;
    let device = prove_challenge(socket, purpose).await?;
    state
        .lifecycle
        .revalidate(device)
        .await
        .map_err(|_| TransportError::Unauthenticated)?;
    Ok(device)
}

/// Fresh cryptographic proof only. Pairing must not establish a route before approval.
pub(super) async fn prove(
    socket: &mut WebSocket,
    budget: &AuthBudget,
    purpose: AuthPurpose,
) -> Result<VerifiedDevice, TransportError> {
    let _permit = budget
        .clone()
        .try_acquire_owned()
        .map_err(|_| TransportError::Unavailable)?;
    prove_challenge(socket, purpose).await
}

async fn prove_challenge(
    socket: &mut WebSocket,
    purpose: AuthPurpose,
) -> Result<VerifiedDevice, TransportError> {
    let rng = SystemRandom::new();
    let mut nonce = [0u8; CHALLENGE_BYTES];
    rng.fill(&mut nonce)
        .map_err(|_| TransportError::Unavailable)?;
    let challenge = v1::DeviceAuthChallenge {
        nonce: nonce.to_vec(),
    };
    tokio::time::timeout(
        AUTH_TIMEOUT,
        socket.send(Message::Binary(challenge.encode_to_vec().into())),
    )
    .await
    .map_err(|_| TransportError::Unavailable)?
    .map_err(|_| TransportError::Unavailable)?;
    let Some(Ok(Message::Binary(bytes))) = tokio::time::timeout(AUTH_TIMEOUT, socket.recv())
        .await
        .map_err(|_| TransportError::Unauthenticated)?
    else {
        return Err(TransportError::Unauthenticated);
    };
    if bytes.len() > PROOF_LIMIT {
        return Err(TransportError::Unauthenticated);
    }
    let proof = v1::DeviceAuthProof::decode(bytes).map_err(|_| TransportError::Unauthenticated)?;
    let uuid = uuid::Uuid::from_slice(
        &proof
            .device_uuid
            .ok_or(TransportError::Unauthenticated)?
            .value,
    )
    .map_err(|_| TransportError::Unauthenticated)?;
    let device_uuid = DeviceUuid::new(uuid).map_err(|_| TransportError::Unauthenticated)?;
    let point = p256_point(&proof.public_key_spki).map_err(|_| TransportError::Unauthenticated)?;
    if proof.signature.len() != 64 {
        return Err(TransportError::Unauthenticated);
    }
    let message = proof_message(&nonce, uuid.as_bytes(), purpose)
        .map_err(|_| TransportError::Unauthenticated)?;
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, point)
        .verify(&message, &proof.signature)
        .map_err(|_| TransportError::Unauthenticated)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| TransportError::Unavailable)?;
    let expires_unix_ms = u64::try_from(now.as_millis())
        .ok()
        .and_then(|value| value.checked_add(PROOF_SESSION_LIFETIME_MS))
        .ok_or(TransportError::Unavailable)?;
    let device = VerifiedDevice {
        device_uuid,
        key: KeyFingerprint::new(Sha256::digest(&proof.public_key_spki).into()),
        expires_unix_ms,
    };
    Ok(device)
}

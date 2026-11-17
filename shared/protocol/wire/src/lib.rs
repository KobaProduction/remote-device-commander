//! Generated device DTOs and structural validation; never domain models or authorization.

use prost::Message;

pub mod auth;
mod validation;

/// Generated adapter-facing wire types from the authoritative Protobuf source.
// These exact lint exceptions apply only to unedited Prost-generated DTOs.
// Prost emits ProtoBuf prose/helper methods, and independent capability bits
// are wire flags rather than a domain state machine. Handwritten validation
// retains the complete workspace lint policy.
#[allow(
    missing_docs,
    clippy::doc_markdown,
    clippy::must_use_candidate,
    clippy::struct_excessive_bools
)]
pub mod v1 {
    include!(concat!(env!("OUT_DIR"), "/rdc.device.v1.rs"));
}

/// The deterministic descriptor of the same schema used by gRPC and WSS.
pub const FILE_DESCRIPTOR_SET: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/rdc.device.v1.bin"));

/// Current major device protocol version.
pub const PROTOCOL_MAJOR: u32 = 1;
/// Current minor device protocol version.
pub const PROTOCOL_MINOR: u32 = 0;
/// Hard serialized-frame bound before decoding or allocating payload data.
pub const MAX_ENVELOPE_BYTES: usize = 1_048_576;
/// Hard single binary chunk bound; deployment negotiation may lower it.
pub const MAX_CHUNK_BYTES: usize = 262_144;

/// Structural failure before an adapter may map or execute a decoded command.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WireViolation {
    /// The serialized frame exceeds its bounded decode budget.
    FrameTooLarge,
    /// The frame is not valid Protobuf.
    MalformedProtobuf,
    /// A required UUID is missing, nil, or not exactly sixteen bytes.
    InvalidUuid,
    /// The protocol version is absent or has an incompatible major version.
    UnsupportedVersion,
    /// A routed frame has no valid server-assigned connection fence.
    InvalidFence,
    /// The frame or command has no recognized payload.
    MissingPayload,
    /// A byte chunk exceeds its negotiated bound or its offset overflows.
    InvalidChunk,
    /// A value is unknown, absent or outside a structural wire constraint.
    InvalidValue,
}

/// Decode budget derived from reviewed local policy and downward negotiation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DecodeLimits {
    max_envelope_bytes: usize,
    max_chunk_bytes: usize,
}

impl Default for DecodeLimits {
    fn default() -> Self {
        Self {
            max_envelope_bytes: MAX_ENVELOPE_BYTES,
            max_chunk_bytes: MAX_CHUNK_BYTES,
        }
    }
}

impl DecodeLimits {
    /// Create bounded decode limits; peers cannot raise local hard limits.
    ///
    /// # Errors
    /// Returns `InvalidValue` for zero, inconsistent or excessive limits.
    pub fn new(max_envelope_bytes: usize, max_chunk_bytes: usize) -> Result<Self, WireViolation> {
        if max_envelope_bytes == 0
            || max_envelope_bytes > MAX_ENVELOPE_BYTES
            || max_chunk_bytes == 0
            || max_chunk_bytes > MAX_CHUNK_BYTES
            || max_chunk_bytes > max_envelope_bytes
        {
            return Err(WireViolation::InvalidValue);
        }
        Ok(Self {
            max_envelope_bytes,
            max_chunk_bytes,
        })
    }
}

/// Decode an untrusted bounded frame before it reaches application ports.
///
/// # Errors
/// Returns a structural violation. Success does not authorize the claimed device.
pub fn decode_envelope(bytes: &[u8], limits: DecodeLimits) -> Result<v1::Envelope, WireViolation> {
    if bytes.len() > limits.max_envelope_bytes {
        return Err(WireViolation::FrameTooLarge);
    }
    let envelope = v1::Envelope::decode(bytes).map_err(|_| WireViolation::MalformedProtobuf)?;
    validate_envelope(&envelope, limits)?;
    Ok(envelope)
}

/// Validate structural presence, route IDs and bounded chunks after decoding.
///
/// # Errors
/// Returns a structural violation. Authentication and domain policy are separate.
pub fn validate_envelope(
    envelope: &v1::Envelope,
    limits: DecodeLimits,
) -> Result<(), WireViolation> {
    validation::envelope(envelope, limits)
}

/// Decode a bounded auxiliary data frame. Success alone grants no device access.
///
/// # Errors
/// Rejects oversized, malformed or structurally invalid data frames.
pub fn decode_data_envelope(
    bytes: &[u8],
    limits: DecodeLimits,
) -> Result<v1::DataEnvelope, WireViolation> {
    if bytes.len() > limits.max_envelope_bytes {
        return Err(WireViolation::FrameTooLarge);
    }
    let frame = v1::DataEnvelope::decode(bytes).map_err(|_| WireViolation::MalformedProtobuf)?;
    validate_data_envelope(&frame, limits)?;
    Ok(frame)
}

/// Validate the independent auxiliary WSS Protobuf envelope.
///
/// # Errors
/// Rejects missing, oversized or malformed protocol fields.
pub fn validate_data_envelope(
    frame: &v1::DataEnvelope,
    limits: DecodeLimits,
) -> Result<(), WireViolation> {
    validation::data_envelope(frame, limits)
}

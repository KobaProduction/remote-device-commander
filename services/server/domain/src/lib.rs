//! Pure server-side device, access, operation, and transfer invariants.
//! No transport, persistence or identity-provider types are permitted here.

pub mod access;
pub mod device;
pub mod error;
pub mod group;
pub mod ids;
pub mod label;
pub mod operation;
pub mod transfer;

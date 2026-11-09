//! Device application ports and session/transfer coordination.
//! Nothing here opens a process, reads files, or authenticates a peer.

pub mod error;
pub mod ports;
pub mod use_cases;

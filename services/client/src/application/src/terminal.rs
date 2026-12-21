//! Application-owned terminal projections; OS PIDs remain descriptive selectors.
use remote_device_commander_domain::TerminalSessionUuid;
/// Observed state of an owned process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TerminalState {
    /// Still running; no observed exit code.
    Running,
    /// Naturally exited and reaped.
    Exited,
    /// Explicitly terminated and reaped.
    Terminated,
}
/// Bounded terminal metadata without raw output.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TerminalSnapshot {
    /// Explicit resource identity, never inferred from a recycled PID.
    pub terminal_session_uuid: TerminalSessionUuid,
    /// Descriptive child PID; not an ambient control handle.
    pub os_pid: u32,
    /// Observed process lifecycle.
    pub state: TerminalState,
    /// First retained byte offset.
    pub retained_base: u64,
    /// Exclusive produced byte offset.
    pub output_end: u64,
    /// Observed process exit code.
    pub exit_code: Option<i32>,
    /// Last successfully delivered ordered input.
    pub input_sequence: u64,
    /// Reaped child and fully drained output reader.
    pub output_complete: bool,
}
/// One explicit retained byte range. Decoders retain UTF8 state across chunks.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TerminalOutput {
    /// Resource that produced the bytes.
    pub terminal_session_uuid: TerminalSessionUuid,
    /// Starting absolute byte cursor.
    pub offset: u64,
    /// Bounded unmodified PTY bytes.
    pub data: Vec<u8>,
    /// Current retained base.
    pub retained_base: u64,
    /// Current exclusive output end.
    pub output_end: u64,
}

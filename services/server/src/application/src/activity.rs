//! Account-owned, payload-free history of completed operations and lifecycle events.
use crate::PortFuture;
use rdc_server_domain::{DeviceUuid, PrincipalRef};

/// Maximum number of entries returned by the account history view.
pub const HISTORY_LIMIT: u64 = 100;
/// Maximum retained operation summaries for one account.
pub const ACCOUNT_LIMIT: u64 = 1000;
/// Maximum retained operation summaries in the single-writer server registry.
pub const GLOBAL_LIMIT: u64 = 10_000;

/// Closed operation vocabulary; never store caller-controlled command names.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OperationKind {
    /// MCP list devices.
    ListDevices,
    /// MCP start process.
    StartProcess,
    /// MCP read process output.
    ReadProcessOutput,
    /// MCP interact with process.
    InteractWithProcess,
    /// MCP list sessions.
    ListSessions,
    /// MCP download file.
    DownloadFile,
    /// MCP upload file.
    UploadFile,
    /// MCP proxy open.
    ProxyOpen,
    /// MCP proxy request.
    ProxyRequest,
    /// MCP proxy close.
    ProxyClose,
    /// MCP force terminate.
    ForceTerminate,
}
impl OperationKind {
    /// Stable storage and presentation key.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::ListDevices => "list_devices",
            Self::StartProcess => "start_process",
            Self::ReadProcessOutput => "read_process_output",
            Self::InteractWithProcess => "interact_with_process",
            Self::ListSessions => "list_sessions",
            Self::DownloadFile => "download_file",
            Self::UploadFile => "upload_file",
            Self::ProxyOpen => "proxy_open",
            Self::ProxyRequest => "proxy_request",
            Self::ProxyClose => "proxy_close",
            Self::ForceTerminate => "force_terminate",
        }
    }

    /// Rejects unrecognized persisted keys.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "list_devices" => Some(Self::ListDevices),
            "start_process" => Some(Self::StartProcess),
            "read_process_output" => Some(Self::ReadProcessOutput),
            "interact_with_process" => Some(Self::InteractWithProcess),
            "list_sessions" => Some(Self::ListSessions),
            "download_file" => Some(Self::DownloadFile),
            "upload_file" => Some(Self::UploadFile),
            "proxy_open" => Some(Self::ProxyOpen),
            "proxy_request" => Some(Self::ProxyRequest),
            "proxy_close" => Some(Self::ProxyClose),
            "force_terminate" => Some(Self::ForceTerminate),
            _ => None,
        }
    }
}

/// A completed MCP response, not the exit status of an operating-system process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OperationOutcome {
    /// MCP tool returned a non-error result.
    Ok,
    /// MCP tool returned an error result.
    Error,
}
impl OperationOutcome {
    /// Stable storage key.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
        }
    }
    /// Rejects unknown persisted outcomes.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ok" => Some(Self::Ok),
            "error" => Some(Self::Error),
            _ => None,
        }
    }
}

/// Existing durable lifecycle audit vocabulary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LifecycleKind {
    /// device.approved audit event.
    DeviceApproved,
    /// device.resumed audit event.
    DeviceResumed,
    /// device.suspended audit event.
    DeviceSuspended,
    /// device.revoked audit event.
    DeviceRevoked,
    /// device.rejected audit event.
    DeviceRejected,
    /// device.pending audit event.
    DevicePending,
    /// access.granted audit event.
    AccessGranted,
    /// access.revoked audit event.
    AccessRevoked,
    /// access.relinked audit event.
    AccessRelinked,
    /// access.unlinked audit event.
    AccessUnlinked,
}
impl LifecycleKind {
    /// Stable audit key.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::DeviceApproved => "device.approved",
            Self::DeviceResumed => "device.resumed",
            Self::DeviceSuspended => "device.suspended",
            Self::DeviceRevoked => "device.revoked",
            Self::DeviceRejected => "device.rejected",
            Self::DevicePending => "device.pending",
            Self::AccessGranted => "access.granted",
            Self::AccessRevoked => "access.revoked",
            Self::AccessRelinked => "access.relinked",
            Self::AccessUnlinked => "access.unlinked",
        }
    }
    /// Rejects unrecognized audit rows.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "device.approved" => Some(Self::DeviceApproved),
            "device.resumed" => Some(Self::DeviceResumed),
            "device.suspended" => Some(Self::DeviceSuspended),
            "device.revoked" => Some(Self::DeviceRevoked),
            "device.rejected" => Some(Self::DeviceRejected),
            "device.pending" => Some(Self::DevicePending),
            "access.granted" => Some(Self::AccessGranted),
            "access.revoked" => Some(Self::AccessRevoked),
            "access.relinked" => Some(Self::AccessRelinked),
            "access.unlinked" => Some(Self::AccessUnlinked),
            _ => None,
        }
    }
}

/// A bounded diagnostic summary of one completed MCP tool invocation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OperationRecord {
    /// Fixed operation name.
    pub operation: OperationKind,
    /// Caller-supplied valid target, if applicable; no device metadata.
    pub device_uuid: Option<DeviceUuid>,
    /// Tool result classification.
    pub outcome: OperationOutcome,
    /// Monotonic server-side tool duration in milliseconds.
    pub duration_ms: u64,
}

/// An account history item from either durable lifecycle audit or operation history.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HistoryItem {
    /// Opaque unique record identifier.
    pub id: String,
    /// Server wall-clock time in Unix milliseconds.
    pub recorded_unix_ms: u64,
    /// Existing account-scoped device selector, if applicable.
    pub device_uuid: Option<DeviceUuid>,
    /// Record classification.
    pub event: HistoryEvent,
}

/// Explicit distinction between an audit fact and a completed tool call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryEvent {
    /// Existing registry audit fact.
    Lifecycle(LifecycleKind),
    /// Diagnostic tool response.
    Operation {
        /// Fixed operation name.
        operation: OperationKind,
        /// Tool response outcome.
        outcome: OperationOutcome,
        /// Server-side elapsed milliseconds.
        duration_ms: u64,
    },
}

/// Persistence port with authenticated actor scope fixed by the caller.
pub trait ActivityRepository: Send + Sync {
    /// Append a completed tool summary; never changes device authority.
    fn append<'a>(&'a self, actor: &'a PrincipalRef, record: OperationRecord)
    -> PortFuture<'a, ()>;
    /// Return the newest bounded activity for this exact issuer and subject.
    fn recent<'a>(&'a self, actor: &'a PrincipalRef) -> PortFuture<'a, Vec<HistoryItem>>;
}

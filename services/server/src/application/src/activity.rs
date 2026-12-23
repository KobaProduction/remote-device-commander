//! Account-owned, payload-free history of completed operations and lifecycle events.
use crate::{PortFuture, UseCaseError};
use rdc_server_domain::{DeviceUuid, PrincipalRef};
use std::collections::BTreeMap;

/// Maximum number of entries returned by the account history view.
pub const HISTORY_LIMIT: u64 = 100;
/// Maximum retained operation summaries for one account.
pub const ACCOUNT_LIMIT: u64 = 1000;
/// Maximum retained operation summaries in the single-writer server registry.
pub const GLOBAL_LIMIT: u64 = 10_000;

/// Closed operation vocabulary; never store caller-controlled command names.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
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
            Self::StartProcess => "create_terminal",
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
            "create_terminal" | "start_process" => Some(Self::StartProcess),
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
    /// Control enabled by the account owner.
    ControlEnabled,
    /// Control disabled by the account owner.
    ControlDisabled,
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
            Self::ControlEnabled => "control.enabled",
            Self::ControlDisabled => "control.disabled",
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
            "control.enabled" => Some(Self::ControlEnabled),
            "control.disabled" => Some(Self::ControlDisabled),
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

/// Stable newest-first continuation, independent of changing record counts.
#[derive(Clone, Debug)]
pub struct HistoryCursor {
    /// UTC Unix milliseconds of the last entry.
    pub recorded_unix_ms: u64,
    /// Unique record identifier.
    pub id: String,
}

/// Account-scoped history query; device selection never confers access.
#[derive(Clone, Debug)]
pub struct HistoryQuery {
    /// Bounded page length.
    pub limit: u16,
    /// Optional device selector within the authenticated actor's own history.
    pub device: Option<DeviceUuid>,
    /// Exclusive newest-first continuation.
    pub before: Option<HistoryCursor>,
}
impl HistoryQuery {
    /// Validate the page limit and cursor before persistence.
    ///
    /// # Errors
    /// Rejects invalid page size or a cursor outside the persisted time range.
    pub fn new(
        limit: u16,
        device: Option<DeviceUuid>,
        before: Option<HistoryCursor>,
    ) -> Result<Self, UseCaseError> {
        if limit == 0
            || u64::from(limit) > HISTORY_LIMIT
            || before
                .as_ref()
                .is_some_and(|c| c.id.len() != 36 || i64::try_from(c.recorded_unix_ms).is_err())
        {
            return Err(UseCaseError::InvalidInput);
        }
        Ok(Self {
            limit,
            device,
            before,
        })
    }
}

/// One bounded history page and the current total of retained records.
pub struct HistoryPage {
    /// Page records, newest first.
    pub items: Vec<HistoryItem>,
    /// Total within the actor/device filter, before applying continuation.
    pub total: u64,
    /// Exclusive continuation if more records exist.
    pub next: Option<HistoryCursor>,
}

/// Outcome counts and latency summaries for completed, retained tool responses.
/// This is neither OS exit status nor lifetime/billing telemetry.
#[derive(Default)]
pub struct UsageCounts {
    /// Non-error responses.
    pub ok: u64,
    /// Error responses.
    pub error: u64,
    sum_duration_ms: u128,
    /// Largest observed duration; absent for an empty sample.
    pub max_duration_ms: Option<u64>,
}

impl UsageCounts {
    fn record(&mut self, outcome: OperationOutcome, duration_ms: u64) {
        match outcome {
            OperationOutcome::Ok => self.ok += 1,
            OperationOutcome::Error => self.error += 1,
        }
        self.sum_duration_ms += u128::from(duration_ms);
        self.max_duration_ms = Some(
            self.max_duration_ms
                .map_or(duration_ms, |old| old.max(duration_ms)),
        );
    }

    /// Number of completed responses in the sample.
    #[must_use]
    pub const fn total(&self) -> u64 {
        self.ok + self.error
    }

    /// Integer mean server-side response duration, or absent for no observations.
    #[must_use]
    pub fn mean_duration_ms(&self) -> Option<u64> {
        self.sum_duration_ms
            .checked_div(u128::from(self.total()))
            .and_then(|mean| u64::try_from(mean).ok())
    }
}

/// A snapshot over the actor's bounded retained MCP operation history.
#[derive(Default)]
pub struct UsageStats {
    /// Overall completed response statistics.
    pub counts: UsageCounts,
    /// Earliest retained operation timestamp in this selection.
    pub first_recorded_unix_ms: Option<u64>,
    /// Latest retained operation timestamp in this selection.
    pub last_recorded_unix_ms: Option<u64>,
    /// Statistics grouped by fixed operation name.
    pub by_tool: BTreeMap<OperationKind, UsageCounts>,
}

impl UsageStats {
    /// Summarize bounded history records without counting registry lifecycle events.
    ///
    /// # Errors
    /// Rejects an over-limit history rather than reporting silently truncated counts.
    pub fn summarize(items: &[HistoryItem]) -> Result<Self, UseCaseError> {
        if u64::try_from(items.len()).map_err(|_| UseCaseError::Unavailable)? > ACCOUNT_LIMIT {
            return Err(UseCaseError::Unavailable);
        }
        let mut stats = Self::default();
        for item in items {
            let HistoryEvent::Operation {
                operation,
                outcome,
                duration_ms,
            } = item.event
            else {
                continue;
            };
            stats.counts.record(outcome, duration_ms);
            stats
                .by_tool
                .entry(operation)
                .or_default()
                .record(outcome, duration_ms);
            let time = item.recorded_unix_ms;
            stats.first_recorded_unix_ms = Some(
                stats
                    .first_recorded_unix_ms
                    .map_or(time, |old| old.min(time)),
            );
            stats.last_recorded_unix_ms = Some(
                stats
                    .last_recorded_unix_ms
                    .map_or(time, |old| old.max(time)),
            );
        }
        Ok(stats)
    }
}

/// Persistence port with authenticated actor scope fixed by the caller.
pub trait ActivityRepository: Send + Sync {
    /// Append a completed tool summary; never changes device authority.
    fn append<'a>(&'a self, actor: &'a PrincipalRef, record: OperationRecord)
    -> PortFuture<'a, ()>;
    /// Return one page of retained history for the exact issuer and subject.
    fn page<'a>(
        &'a self,
        actor: &'a PrincipalRef,
        query: HistoryQuery,
    ) -> PortFuture<'a, HistoryPage>;
    /// Summarize retained operation responses for the exact actor, optionally filtered by a device selector in that actor's own history.
    fn usage_stats<'a>(
        &'a self,
        actor: &'a PrincipalRef,
        device: Option<DeviceUuid>,
    ) -> PortFuture<'a, UsageStats>;
    /// Return the newest bounded activity for this exact issuer and subject.
    fn recent<'a>(&'a self, actor: &'a PrincipalRef) -> PortFuture<'a, Vec<HistoryItem>> {
        Box::pin(async move {
            let query = HistoryQuery::new(100, None, None)?;
            Ok(self.page(actor, query).await?.items)
        })
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::LifecycleKind;

    #[test]
    fn control_audit_events_are_supported_in_history() {
        for (key, kind) in [
            ("control.enabled", LifecycleKind::ControlEnabled),
            ("control.disabled", LifecycleKind::ControlDisabled),
        ] {
            assert_eq!(LifecycleKind::parse(key), Some(kind));
            assert_eq!(kind.key(), key);
        }
    }
}

//! Async application ports; adapters own the SDKs, threads, transactions and retry policy.

use crate::error::PortError;
use rdc_server_domain::{
    access::{AccessGrant, AdministrativeAction, Subject},
    device::{Device, DeviceStatus},
    ids::{DeviceId, OperationId},
    operation::Operation,
};
use std::{future::Future, pin::Pin};

/// Object-safe asynchronous boundary, including future Send guarantees.
pub type PortFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Audit actions with no arguments, output, paths, or credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditAction {
    /// Administrative device approval.
    DeviceApproved(DeviceId),
    /// Administrative device revocation.
    DeviceRevoked(DeviceId),
    /// Authorized operation registered durably.
    OperationQueued(OperationId),
}

/// Audit record stored atomically with the related state mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEvent {
    /// Verified principal responsible for the action.
    pub actor: Subject,
    /// Narrow action identifier; no raw command content.
    pub action: AuditAction,
}

/// Atomic device metadata and audit persistence with compare-and-swap guards.
pub trait DeviceStore: Send + Sync {
    /// Retrieve device, or none when absent.
    fn get(&self, id: DeviceId) -> PortFuture<'_, Result<Option<Device>, PortError>>;

    /// Save only if persisted status still matches the pre-transition value;
    /// persist audit event in the same transaction.
    fn save_transition(
        &self,
        record: Device,
        expected: DeviceStatus,
        event: AuditEvent,
    ) -> PortFuture<'_, Result<(), PortError>>;
}

/// Administrative authorization independent of login and provider administration.
pub trait AdministrativeAuthorizer: Send + Sync {
    /// Caller identity must already have been verified by the external adapter.
    fn permitted(
        &self,
        actor: &Subject,
        action: AdministrativeAction,
    ) -> PortFuture<'_, Result<bool, PortError>>;
}

/// Application access grants, separate from provider authentication.
pub trait GrantStore: Send + Sync {
    /// Query grants for this exact issuer/subject and device only.
    fn get(
        &self,
        actor: &Subject,
        device: DeviceId,
    ) -> PortFuture<'_, Result<Vec<AccessGrant>, PortError>>;
}

/// Atomic, idempotent queue insertion with audit; never dispatch a shell command here.
pub trait OperationStore: Send + Sync {
    /// Look up a previously registered operation.
    fn get(&self, id: OperationId) -> PortFuture<'_, Result<Option<Operation>, PortError>>;

    /// Insert operation exactly once, recording audit in the same transaction.
    /// Return the existing record when the ID is already present.
    fn insert_if_absent(
        &self,
        operation: Operation,
        event: AuditEvent,
    ) -> PortFuture<'_, Result<InsertOperation, PortError>>;
}

/// Outcome of conditional operation insertion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsertOperation {
    /// New record persisted.
    Inserted(Operation),
    /// Duplicate ID, returns the authoritative existing record.
    Existing(Operation),
}

/// Optional external user directory, not required for OIDC authentication.
pub trait IdentityDirectory: Send + Sync {
    /// Read a scoped external user summary, if supported by the provider.
    fn find(&self, subject: &Subject) -> PortFuture<'_, Result<Option<ExternalUser>, PortError>>;
}

/// Minimal external identity summary; no passwords or provider role objects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalUser {
    /// Compound issuer + subject identity.
    pub subject: Subject,
    /// Display label from external directory metadata.
    pub display_name: Option<String>,
}

/// Separate optional external user provisioning boundary.
pub trait IdentityProvisioner: Send + Sync {
    /// Disable an external user only when operator-approved and provider-supported.
    fn disable(&self, subject: &Subject) -> PortFuture<'_, Result<(), PortError>>;
}

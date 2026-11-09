//! Behavior tests with deterministic in-memory port adapters.

use rdc_server_application::{
    error::{ApplicationError, PortError},
    ports::{
        AdministrativeAuthorizer, AuditAction, AuditEvent, DeviceStore, GrantStore,
        InsertOperation, OperationStore, PortFuture,
    },
    use_cases::{DeviceAdministration, PrepareOperation},
};
use rdc_server_domain::{
    access::{AccessGrant, AdministrativeAction, Subject},
    device::{Capability, Device, DeviceStatus},
    error::DomainError,
    ids::{DeviceId, OperationId},
    operation::{Operation, OperationKind, OperationStatus},
};
use std::{
    collections::{BTreeSet, HashMap},
    future::Future,
    pin::pin,
    sync::Mutex,
    task::{Context, Poll, Waker},
};

fn run<F: Future>(future: F) -> F::Output {
    let mut pinned = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    match pinned.as_mut().poll(&mut cx) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("in-memory port unexpectedly awaited a pending operation"),
    }
}

fn device_id() -> DeviceId {
    "00000000-0000-0000-0000-000000000001"
        .parse()
        .unwrap_or_else(|e| panic!("{e}"))
}
fn operation_id() -> OperationId {
    "00000000-0000-0000-0000-000000000002"
        .parse()
        .unwrap_or_else(|e| panic!("{e}"))
}
fn actor() -> Subject {
    Subject::new("https://trusted-issuer.invalid", "operator-1").unwrap_or_else(|e| panic!("{e}"))
}
fn device() -> Device {
    Device::pending(
        device_id(),
        "test-device",
        BTreeSet::from([Capability::Terminal, Capability::Files]),
    )
    .unwrap_or_else(|e| panic!("{e}"))
}

#[derive(Default)]
struct DeviceDb {
    devices: HashMap<DeviceId, Device>,
    audit: Vec<AuditEvent>,
}
#[derive(Default)]
struct FakeDevices(Mutex<DeviceDb>);
impl FakeDevices {
    fn with_device(record: Device) -> Self {
        let mut inner = DeviceDb::default();
        inner.devices.insert(record.id(), record);
        Self(Mutex::new(inner))
    }
    fn audit(&self) -> Vec<AuditEvent> {
        self.0
            .lock()
            .unwrap_or_else(|e| panic!("{e}"))
            .audit
            .clone()
    }
}
impl DeviceStore for FakeDevices {
    fn get(&self, id: DeviceId) -> PortFuture<'_, Result<Option<Device>, PortError>> {
        let result = self
            .0
            .lock()
            .map_err(|_| PortError::Unavailable)
            .map(|inner| inner.devices.get(&id).cloned());
        Box::pin(std::future::ready(result))
    }
    fn save_transition(
        &self,
        record: Device,
        expected: DeviceStatus,
        event: AuditEvent,
    ) -> PortFuture<'_, Result<(), PortError>> {
        let result = self
            .0
            .lock()
            .map_err(|_| PortError::Unavailable)
            .and_then(|mut inner| {
                let current = inner.devices.get(&record.id()).ok_or(PortError::Conflict)?;
                if current.status() != expected {
                    return Err(PortError::Conflict);
                }
                inner.devices.insert(record.id(), record);
                inner.audit.push(event);
                Ok(())
            });
        Box::pin(std::future::ready(result))
    }
}

struct FakeAdmin {
    granted: bool,
}
impl AdministrativeAuthorizer for FakeAdmin {
    fn permitted(
        &self,
        _subject: &Subject,
        _action: AdministrativeAction,
    ) -> PortFuture<'_, Result<bool, PortError>> {
        Box::pin(std::future::ready(Ok(self.granted)))
    }
}

#[derive(Default)]
struct FakeGrants(Mutex<Vec<AccessGrant>>);
impl GrantStore for FakeGrants {
    fn get(
        &self,
        actor: &Subject,
        device: DeviceId,
    ) -> PortFuture<'_, Result<Vec<AccessGrant>, PortError>> {
        let result = self
            .0
            .lock()
            .map_err(|_| PortError::Unavailable)
            .map(|entries| {
                entries
                    .iter()
                    .filter(|entry| entry.subject() == actor && entry.device() == device)
                    .cloned()
                    .collect()
            });
        Box::pin(std::future::ready(result))
    }
}

#[derive(Default)]
struct OperationDb {
    entries: HashMap<OperationId, Operation>,
    audit: Vec<AuditEvent>,
}
#[derive(Default)]
struct FakeOperations(Mutex<OperationDb>);
impl FakeOperations {
    fn audit_count(&self) -> usize {
        self.0.lock().unwrap_or_else(|e| panic!("{e}")).audit.len()
    }
}
impl OperationStore for FakeOperations {
    fn get(&self, id: OperationId) -> PortFuture<'_, Result<Option<Operation>, PortError>> {
        let result = self
            .0
            .lock()
            .map_err(|_| PortError::Unavailable)
            .map(|inner| inner.entries.get(&id).cloned());
        Box::pin(std::future::ready(result))
    }
    fn insert_if_absent(
        &self,
        operation: Operation,
        event: AuditEvent,
    ) -> PortFuture<'_, Result<InsertOperation, PortError>> {
        let result = self
            .0
            .lock()
            .map_err(|_| PortError::Unavailable)
            .map(|mut inner| {
                if let Some(existing) = inner.entries.get(&operation.id()) {
                    return InsertOperation::Existing(existing.clone());
                }
                inner.entries.insert(operation.id(), operation.clone());
                inner.audit.push(event);
                InsertOperation::Inserted(operation)
            });
        Box::pin(std::future::ready(result))
    }
}

#[test]
fn administration_requires_permission_and_audits_only_actual_transitions() {
    let devices = FakeDevices::with_device(device());
    let denied = FakeAdmin { granted: false };
    let granted = FakeAdmin { granted: true };
    let caller = actor();
    let admin = DeviceAdministration {
        devices: &devices,
        authorization: &denied,
    };
    assert_eq!(
        run(admin.approve(&caller, device_id())),
        Err(ApplicationError::PermissionDenied)
    );
    assert!(devices.audit().is_empty());

    let admin = DeviceAdministration {
        devices: &devices,
        authorization: &granted,
    };
    assert_eq!(
        run(admin.approve(&caller, device_id())).map(|d| d.status()),
        Ok(DeviceStatus::Approved)
    );
    assert_eq!(
        run(admin.approve(&caller, device_id())).map(|d| d.status()),
        Ok(DeviceStatus::Approved)
    );
    assert_eq!(devices.audit().len(), 1);
    assert_eq!(
        devices.audit()[0].action,
        AuditAction::DeviceApproved(device_id())
    );
    assert_eq!(
        run(admin.revoke(&caller, device_id())).map(|d| d.status()),
        Ok(DeviceStatus::Revoked)
    );
    assert_eq!(
        run(admin.approve(&caller, device_id())),
        Err(ApplicationError::Domain(DomainError::InvalidTransition))
    );
    assert_eq!(devices.audit().len(), 2);
}

#[test]
fn queue_requires_grant_and_approval_and_deduplicates_exact_request() {
    let devices = FakeDevices::with_device(device());
    let grants = FakeGrants::default();
    let operations = FakeOperations::default();
    let caller = actor();
    let queue = PrepareOperation {
        devices: &devices,
        grants: &grants,
        operations: &operations,
    };
    let request = Operation::queued(
        operation_id(),
        device_id(),
        OperationKind::StartTerminal,
        [7; 32],
    );

    assert_eq!(
        run(queue.queue(&caller, request.clone())),
        Err(ApplicationError::Domain(DomainError::AccessDenied))
    );
    grants.0.lock().unwrap_or_else(|e| panic!("{e}")).push(
        AccessGrant::new(
            caller.clone(),
            device_id(),
            BTreeSet::from([Capability::Terminal]),
        )
        .unwrap_or_else(|e| panic!("{e}")),
    );
    assert_eq!(
        run(queue.queue(&caller, request.clone())),
        Err(ApplicationError::Domain(DomainError::DeviceNotApproved))
    );
    let admin = DeviceAdministration {
        devices: &devices,
        authorization: &FakeAdmin { granted: true },
    };
    assert!(run(admin.approve(&caller, device_id())).is_ok());

    assert_eq!(
        run(queue.queue(&caller, request.clone())).map(|d| d.status()),
        Ok(OperationStatus::Queued)
    );
    assert_eq!(
        run(queue.queue(&caller, request.clone())),
        Ok(request.clone())
    );
    assert_eq!(operations.audit_count(), 1);
    let conflicting = Operation::queued(
        operation_id(),
        device_id(),
        OperationKind::StartTerminal,
        [8; 32],
    );
    assert_eq!(
        run(queue.queue(&caller, conflicting)),
        Err(ApplicationError::Domain(DomainError::OperationConflict))
    );
    assert!(run(admin.revoke(&caller, device_id())).is_ok());
    assert_eq!(
        run(queue.queue(&caller, request)),
        Err(ApplicationError::Domain(DomainError::DeviceNotApproved))
    );
}

#[test]
fn stale_device_transition_is_rejected_without_audit() {
    let devices = FakeDevices::with_device(device());
    let stale = device();
    let caller = actor();
    let admin = DeviceAdministration {
        devices: &devices,
        authorization: &FakeAdmin { granted: true },
    };
    assert!(run(admin.approve(&caller, device_id())).is_ok());
    let result = run(devices.save_transition(
        stale,
        DeviceStatus::Pending,
        AuditEvent {
            actor: caller,
            action: AuditAction::DeviceRevoked(device_id()),
        },
    ));
    assert_eq!(result, Err(PortError::Conflict));
    assert_eq!(devices.audit().len(), 1);
}

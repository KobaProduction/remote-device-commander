//! Enrollment administration and authorized durable operation preparation.

use crate::{
    error::ApplicationError,
    ports::{
        AdministrativeAuthorizer, AuditAction, AuditEvent, DeviceStore, GrantStore,
        InsertOperation, OperationStore,
    },
};
use rdc_server_domain::{
    access::{AdministrativeAction, Subject},
    device::Device,
    error::DomainError,
    ids::DeviceId,
    operation::Operation,
};

/// Use case for approved administrative device state transitions.
pub struct DeviceAdministration<'a> {
    /// Repository is responsible for transactional device + audit persistence.
    pub devices: &'a dyn DeviceStore,
    /// Administrative authorization is an independent policy port.
    pub authorization: &'a dyn AdministrativeAuthorizer,
}

impl DeviceAdministration<'_> {
    /// Approve a pending device with an explicit administrative permission.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub async fn approve(
        &self,
        actor: &Subject,
        device_id: DeviceId,
    ) -> Result<Device, ApplicationError> {
        if !self
            .authorization
            .permitted(actor, AdministrativeAction::ApproveDevice)
            .await?
        {
            return Err(ApplicationError::PermissionDenied);
        }
        let mut device = self
            .devices
            .get(device_id)
            .await?
            .ok_or(ApplicationError::NotFound)?;
        let old_status = device.status();
        if device.approve()? {
            self.devices
                .save_transition(
                    device.clone(),
                    old_status,
                    AuditEvent {
                        actor: actor.clone(),
                        action: AuditAction::DeviceApproved(device_id),
                    },
                )
                .await?;
        }
        Ok(device)
    }

    /// Revoke a device without inferring permission from network location.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub async fn revoke(
        &self,
        actor: &Subject,
        device_id: DeviceId,
    ) -> Result<Device, ApplicationError> {
        if !self
            .authorization
            .permitted(actor, AdministrativeAction::RevokeDevice)
            .await?
        {
            return Err(ApplicationError::PermissionDenied);
        }
        let mut device = self
            .devices
            .get(device_id)
            .await?
            .ok_or(ApplicationError::NotFound)?;
        let old_status = device.status();
        if device.revoke() {
            self.devices
                .save_transition(
                    device.clone(),
                    old_status,
                    AuditEvent {
                        actor: actor.clone(),
                        action: AuditAction::DeviceRevoked(device_id),
                    },
                )
                .await?;
        }
        Ok(device)
    }
}

/// Use case for safely registering work without executing it.
pub struct PrepareOperation<'a> {
    /// Device metadata repository.
    pub devices: &'a dyn DeviceStore,
    /// Application-specific explicit grants.
    pub grants: &'a dyn GrantStore,
    /// Transactionally inserted operations.
    pub operations: &'a dyn OperationStore,
}

impl PrepareOperation<'_> {
    /// Authorize operation, then insert it once by ID + request digest.
    ///
    /// This does not deliver or run any command. Transport dispatch is a separate
    /// future use case that must follow the durable operation reconciliation contract.
    ///
    /// # Errors
    /// Returns an error if the invariant, permission, or storage boundary rejects the action.
    pub async fn queue(
        &self,
        actor: &Subject,
        requested: Operation,
    ) -> Result<Operation, ApplicationError> {
        let capability = requested.kind().capability();
        let device_id = requested.device();
        let grants = self.grants.get(actor, device_id).await?;
        if !grants
            .iter()
            .any(|grant| grant.allows(actor, device_id, capability))
        {
            return Err(DomainError::AccessDenied.into());
        }
        let device = self
            .devices
            .get(device_id)
            .await?
            .ok_or(ApplicationError::NotFound)?;
        device.require(capability)?;

        if let Some(existing) = self.operations.get(requested.id()).await? {
            return Self::same_request(existing, &requested);
        }
        let inserted = self
            .operations
            .insert_if_absent(
                requested.clone(),
                AuditEvent {
                    actor: actor.clone(),
                    action: AuditAction::OperationQueued(requested.id()),
                },
            )
            .await?;
        match inserted {
            InsertOperation::Inserted(operation) | InsertOperation::Existing(operation) => {
                Self::same_request(operation, &requested)
            }
        }
    }

    fn same_request(
        existing: Operation,
        requested: &Operation,
    ) -> Result<Operation, ApplicationError> {
        if !existing.matches_request(requested) {
            return Err(DomainError::OperationConflict.into());
        }
        Ok(existing)
    }
}

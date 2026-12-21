//! Bounded device-initiated pairing transactions shared by WSS and browser adapters.
//! No pending request creates a route or grants access.
use crate::enrollment::inspect_csr;
use rdc_protocol_wire::v1::{DevicePairingRequest, DevicePairingStatus};
use rdc_server_application::{
    DeviceRegistry, OperatingSystem,
    pairing::PendingPairing,
    registry::{Enrollment, RegistryCommands, RegistryError},
    routing::VerifiedDevice,
};
use rdc_server_domain::{DeviceUuid, EnrollmentStatus, PrincipalRef};
use ring::rand::{SecureRandom as _, SystemRandom};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::sync::oneshot;
use utoipa::ToSchema;

pub(crate) const LIFETIME: Duration = Duration::from_mins(10);
const CAPACITY: usize = 32;
const MAX_ATTEMPTS: u8 = 5;
const LOOKUP_WINDOW: Duration = Duration::from_mins(1);
const LOOKUP_LIMIT: u16 = 128;

/// Descriptive facts from the proved device, not authorization claims.
#[derive(Clone, Serialize, ToSchema)]
pub struct PairingPreview {
    device_uuid: String,
    hostname: String,
    os: String,
    architecture: String,
    os_version: String,
    cpu_model: String,
    memory_bytes: String,
    logical_cpus: u32,
    client_version: String,
    temporary: bool,
}

struct Entry {
    pending: PendingPairing,
    preview: PairingPreview,
    code_hash: [u8; 32],
    deadline: Instant,
    attempts: u8,
    relink: bool,
    result: oneshot::Sender<DevicePairingStatus>,
}

/// Shared volatile pairing admissions; durable authority remains the registry.
pub struct PairingHub {
    registry: Arc<dyn DeviceRegistry>,
    commands: Arc<RegistryCommands>,
    browser_enabled: bool,
    entries: Mutex<BTreeMap<uuid::Uuid, Entry>>,
    lookup_budget: Mutex<(Instant, u16)>,
}

pub(crate) enum Admission {
    Complete(DevicePairingStatus),
    Pending(Ticket),
}

pub(crate) struct Ticket {
    hub: Arc<PairingHub>,
    pub(crate) uuid: uuid::Uuid,
    pub(crate) code: String,
    pub(crate) temporary: bool,
    pub(crate) result: oneshot::Receiver<DevicePairingStatus>,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if let Ok(mut entries) = self.hub.entries.lock() {
            entries.remove(&self.uuid);
        }
    }
}

fn bounded(value: &str, max: usize, required: bool) -> bool {
    value.len() <= max
        && (!required || !value.trim().is_empty())
        && !value.chars().any(char::is_control)
}

fn preview(peer: VerifiedDevice, request: &DevicePairingRequest) -> Option<PairingPreview> {
    if !bounded(&request.hostname, 128, true)
        || !bounded(&request.os, 32, true)
        || !bounded(&request.architecture, 128, true)
        || !bounded(&request.os_version, 512, false)
        || !bounded(&request.cpu_model, 512, false)
        || !bounded(&request.client_version, 64, true)
    {
        return None;
    }
    Some(PairingPreview {
        device_uuid: peer.device_uuid.value().to_string(),
        hostname: request.hostname.clone(),
        os: request.os.clone(),
        architecture: request.architecture.clone(),
        os_version: request.os_version.clone(),
        cpu_model: request.cpu_model.clone(),
        memory_bytes: request.memory_bytes.to_string(),
        logical_cpus: request.logical_cpus,
        client_version: request.client_version.clone(),
        temporary: request.temporary,
    })
}

fn code_hash(value: &str) -> [u8; 32] {
    Sha256::digest(value.as_bytes()).into()
}

fn generate_code() -> Option<String> {
    let mut random = [0; 8];
    SystemRandom::new().fill(&mut random).ok()?;
    Some(format!(
        "{:010X}",
        u64::from_be_bytes(random) & 0xff_ffff_ffff
    ))
}

impl PairingHub {
    pub(crate) async fn unregister(&self, peer: VerifiedDevice) -> Result<(), RegistryError> {
        self.commands.unregister(peer).await
    }

    /// Compose one bounded live pairing store with the persistent registry.
    #[must_use]
    pub fn new(
        registry: Arc<dyn DeviceRegistry>,
        commands: Arc<RegistryCommands>,
        browser_enabled: bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            registry,
            commands,
            browser_enabled,
            entries: Mutex::new(BTreeMap::new()),
            lookup_budget: Mutex::new((Instant::now(), 0)),
        })
    }

    pub(crate) async fn admit(
        self: &Arc<Self>,
        peer: VerifiedDevice,
        request: DevicePairingRequest,
    ) -> Admission {
        use DevicePairingStatus as S;
        if request.temporary && request.relink {
            return Admission::Complete(S::Rejected);
        }
        let relink = match self.registry.get(peer.device_uuid).await {
            Ok(Some(record)) => {
                if request.temporary
                    || record.registration.is_temporary()
                    || record.registration.key() != peer.key
                    || record.registration.status() != EnrollmentStatus::Approved
                {
                    return Admission::Complete(S::Rejected);
                }
                if !request.relink {
                    return Admission::Complete(S::Approved);
                }
                match self.commands.relink_available(peer.device_uuid).await {
                    Ok(true) => true,
                    Ok(false) => return Admission::Complete(S::Rejected),
                    Err(_) => return Admission::Complete(S::Unavailable),
                }
            }
            Err(_) => return Admission::Complete(S::Unavailable),
            Ok(None) => false,
        };
        if !self.browser_enabled {
            return Admission::Complete(S::Disabled);
        }
        let Some(preview) = preview(peer, &request) else {
            return Admission::Complete(S::Rejected);
        };
        let Ok(csr) = inspect_csr(&request.csr) else {
            return Admission::Complete(S::Rejected);
        };
        if csr.key != peer.key {
            return Admission::Complete(S::Rejected);
        }
        let enrollment = Enrollment {
            device_uuid: peer.device_uuid,
            label: preview.hostname.clone(),
            os: match preview.os.as_str() {
                "linux" => OperatingSystem::Linux,
                "windows" => OperatingSystem::Windows,
                _ => OperatingSystem::Unknown,
            },
            architecture: preview.architecture.clone(),
            key: peer.key,
            csr_sha256: csr.csr_sha256,
            temporary: request.temporary,
        };
        self.insert(enrollment, preview, relink)
            .map_or_else(Admission::Complete, Admission::Pending)
    }

    fn insert(
        self: &Arc<Self>,
        enrollment: Enrollment,
        preview: PairingPreview,
        relink: bool,
    ) -> Result<Ticket, DevicePairingStatus> {
        use DevicePairingStatus as S;
        let code = generate_code().ok_or(S::Unavailable)?;
        let uuid = uuid::Uuid::new_v4();
        let now = Instant::now();
        let deadline = now + LIFETIME;
        let mut entries = self.entries.lock().map_err(|_| S::Unavailable)?;
        entries.retain(|_, entry| entry.deadline > now && !entry.result.is_closed());
        if entries.len() >= CAPACITY
            || entries
                .values()
                .any(|entry| entry.preview.device_uuid == preview.device_uuid)
        {
            return Err(S::Busy);
        }
        // Manual code lookup must be unambiguous across live offers.
        let digest = code_hash(&code);
        if entries
            .values()
            .any(|entry| bool::from(entry.code_hash.ct_eq(&digest)))
        {
            return Err(S::Busy);
        }
        let (sender, receiver) = oneshot::channel();
        let temporary = preview.temporary;
        entries.insert(
            uuid,
            Entry {
                pending: PendingPairing::new(enrollment, deadline),
                preview,
                code_hash: digest,
                deadline,
                attempts: 0,
                relink,
                result: sender,
            },
        );
        Ok(Ticket {
            hub: Arc::clone(self),
            uuid,
            code,
            temporary,
            result: receiver,
        })
    }

    pub(crate) fn preview(&self, uuid: uuid::Uuid) -> Option<PairingPreview> {
        let entries = self.entries.lock().ok()?;
        let entry = entries.get(&uuid)?;
        (entry.deadline > Instant::now() && !entry.result.is_closed())
            .then(|| entry.preview.clone())
    }

    // The browser-only lookup does not claim or consume the request.
    // Unknown codes have no transaction-local counter, so bound the global
    // search rate and keep the existing confirmation-attempt bound as well.
    pub(crate) fn lookup(&self, code: &str) -> Result<uuid::Uuid, ConfirmError> {
        let now = Instant::now();
        {
            let mut budget = self
                .lookup_budget
                .lock()
                .map_err(|_| ConfirmError::Unavailable)?;
            if now.duration_since(budget.0) >= LOOKUP_WINDOW {
                *budget = (now, 0);
            }
            if budget.1 >= LOOKUP_LIMIT {
                return Err(ConfirmError::RateLimited);
            }
            budget.1 += 1;
        }
        let code = code.trim();
        if code.len() != 10 || !code.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(ConfirmError::InvalidCode);
        }
        let digest = code_hash(&code.to_ascii_uppercase());
        let entries = self.entries.lock().map_err(|_| ConfirmError::Unavailable)?;
        entries
            .iter()
            .find(|(_, entry)| {
                entry.deadline > now
                    && !entry.result.is_closed()
                    && bool::from(entry.code_hash.ct_eq(&digest))
            })
            .map(|(id, _)| *id)
            .ok_or(ConfirmError::Missing)
    }

    fn consume(&self, uuid: uuid::Uuid, code: &str) -> Result<Entry, ConfirmError> {
        let mut entries = self.entries.lock().map_err(|_| ConfirmError::Unavailable)?;
        let entry = entries.get_mut(&uuid).ok_or(ConfirmError::Missing)?;
        if entry.deadline <= Instant::now() || entry.result.is_closed() {
            entries.remove(&uuid);
            return Err(ConfirmError::Missing);
        }
        if code.len() != 10 || !bool::from(entry.code_hash.ct_eq(&code_hash(code))) {
            entry.attempts += 1;
            if entry.attempts >= MAX_ATTEMPTS
                && let Some(entry) = entries.remove(&uuid)
            {
                let _ = entry.result.send(DevicePairingStatus::Rejected);
            }
            return Err(ConfirmError::InvalidCode);
        }
        entries.remove(&uuid).ok_or(ConfirmError::Missing)
    }

    pub(crate) async fn confirm(
        &self,
        uuid: uuid::Uuid,
        code: &str,
        principal: PrincipalRef,
    ) -> Result<(), ConfirmError> {
        let mut entry = self.consume(uuid, code)?;
        let now = Instant::now();
        // The independent code displayed on the live device is explicit
        // device-side consent to bind this authenticated browser account.
        entry
            .pending
            .claim(principal.clone(), now)
            .map_err(|_| ConfirmError::Missing)?;
        let confirmed = entry
            .pending
            .confirm(&principal, now)
            .map_err(|_| ConfirmError::Missing)?;
        let result = if entry.relink {
            self.commands.complete_relink(confirmed).await
        } else {
            self.commands.complete_pairing(confirmed).await
        };
        let status = match result {
            Ok(()) => DevicePairingStatus::Approved,
            Err(RegistryError::Conflict | RegistryError::Invalid) => DevicePairingStatus::Rejected,
            Err(_) => DevicePairingStatus::Unavailable,
        };
        let _ = entry.result.send(status);
        match status {
            DevicePairingStatus::Approved => Ok(()),
            DevicePairingStatus::Rejected => Err(ConfirmError::Conflict),
            _ => Err(ConfirmError::Unavailable),
        }
    }

    pub(crate) async fn remove_from_account(
        &self,
        principal: &PrincipalRef,
        device: DeviceUuid,
    ) -> Result<(), RegistryError> {
        self.commands.unlink(principal, device).await
    }

    pub(crate) async fn remove_all_from_account(
        &self,
        principal: &PrincipalRef,
    ) -> Result<(), RegistryError> {
        self.commands.unlink_all(principal).await
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfirmError {
    Missing,
    InvalidCode,
    RateLimited,
    Conflict,
    Unavailable,
}

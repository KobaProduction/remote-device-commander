//! Bounded, descriptive platform facts; never a source of device identity.
use remote_device_commander_domain::Error;
use serde::Serialize;
use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};

/// Facts reported by the running device and the compiled executable.
#[derive(Debug, Serialize)]
pub struct SystemInfo {
    hostname: Option<String>,
    os: &'static str,
    os_version: Option<String>,
    kernel_version: Option<String>,
    cpu_architecture: Option<String>,
    cpu_model: Option<String>,
    logical_cpus: Option<usize>,
    memory_bytes: Option<u64>,
    binary_architecture: &'static str,
    binary_abi: &'static str,
    client_version: &'static str,
}

fn bounded(value: &str) -> Option<String> {
    let cleaned: String = value
        .chars()
        .filter(|ch| !ch.is_control())
        .take(256)
        .collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn abi() -> &'static str {
    if cfg!(target_env = "musl") {
        "musl"
    } else if cfg!(target_env = "gnu") {
        "gnu"
    } else if cfg!(target_env = "msvc") {
        "msvc"
    } else {
        "unknown"
    }
}

/// Collect metadata through native platform APIs; unavailable facts remain absent.
#[must_use]
pub fn collect() -> SystemInfo {
    let system = System::new_with_specifics(
        RefreshKind::nothing()
            .with_cpu(CpuRefreshKind::everything())
            .with_memory(MemoryRefreshKind::everything()),
    )
    .ok();
    SystemInfo {
        hostname: System::host_name().ok().as_deref().and_then(bounded),
        os: std::env::consts::OS,
        os_version: System::long_os_version().ok().as_deref().and_then(bounded),
        kernel_version: System::kernel_version().ok().as_deref().and_then(bounded),
        cpu_architecture: bounded(&System::cpu_arch()),
        cpu_model: system
            .as_ref()
            .and_then(|system| system.cpus().first())
            .and_then(|cpu| bounded(cpu.brand())),
        logical_cpus: system
            .as_ref()
            .map(|system| system.cpus().len())
            .filter(|count| *count > 0),
        memory_bytes: system
            .as_ref()
            .map(System::total_memory)
            .filter(|bytes| *bytes > 0),
        binary_architecture: std::env::consts::ARCH,
        binary_abi: abi(),
        client_version: option_env!("RDC_BUILD_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")),
    }
}

fn limit_bytes(mut value: String, max: usize) -> String {
    if value.len() > max {
        value.truncate(value.floor_char_boundary(max));
    }
    value
}

/// Map descriptive local facts to the versioned pairing request.
#[must_use]
pub fn pairing_request(csr: Vec<u8>) -> crate::wire::DevicePairingRequest {
    let info = collect();
    crate::wire::DevicePairingRequest {
        csr,
        hostname: limit_bytes(
            info.hostname.unwrap_or_else(|| "Unnamed device".into()),
            128,
        ),
        os: info.os.into(),
        architecture: limit_bytes(
            info.cpu_architecture
                .unwrap_or_else(|| info.binary_architecture.into()),
            128,
        ),
        os_version: limit_bytes(info.os_version.unwrap_or_default(), 512),
        cpu_model: limit_bytes(info.cpu_model.unwrap_or_default(), 512),
        memory_bytes: info.memory_bytes.unwrap_or_default(),
        logical_cpus: info
            .logical_cpus
            .and_then(|count| u32::try_from(count).ok())
            .unwrap_or_default(),
        client_version: info.client_version.into(),
        relink: false,
        temporary: false,
    }
}

/// Machine-readable, bounded local diagnostic with no credentials or network calls.
///
/// # Errors
/// Returns an error if serialization fails.
pub fn json() -> Result<String, Error> {
    serde_json::to_string_pretty(&collect()).map_err(|_| Error::Internal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_is_bounded_and_unknown_is_not_invented() -> Result<(), Error> {
        assert_eq!(bounded("\n\r "), None);
        assert_eq!(
            bounded(&"a".repeat(300)).map(|value| value.len()),
            Some(256)
        );
        let info = collect();
        assert_eq!(info.os, std::env::consts::OS);
        assert_eq!(info.binary_architecture, std::env::consts::ARCH);
        let serialized = serde_json::to_string(&info).map_err(|_| Error::Internal)?;
        assert!(serialized.len() < 4096);
        Ok(())
    }
}

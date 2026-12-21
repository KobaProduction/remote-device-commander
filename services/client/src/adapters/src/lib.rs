//! Device adapters. Wire DTOs stay outside application and domain crates.

pub mod files;
#[cfg(feature = "http-proxy")]
pub mod http_proxy;
#[cfg(not(feature = "http-proxy"))]
#[path = "http_proxy_disabled.rs"]
pub mod http_proxy;
pub mod identity;
pub mod self_check;
pub mod system_info;
pub mod transport;
pub mod wire_files;
pub mod wire_terminal;
pub use rdc_protocol_wire::v1 as wire;
pub mod terminal;

use remote_device_commander_domain::{
    BootUuid, ConnectionUuid, DeviceUuid, Error, RouteFence, ServerEpochUuid,
};

fn bytes(uuid: Option<rdc_protocol_wire::v1::Uuid>) -> Result<[u8; 16], Error> {
    uuid.ok_or(Error::InvalidArgument)?
        .value
        .try_into()
        .map_err(|_| Error::InvalidArgument)
}

/// Map a structurally decoded route without granting it current-route authority.
///
/// # Errors
/// Returns a typed failure for invalid input, denied policy or an unsuccessful adapter operation.
pub fn route_from_wire(route: rdc_protocol_wire::v1::RouteFence) -> Result<RouteFence, Error> {
    if route.generation == 0 {
        return Err(Error::InvalidArgument);
    }
    Ok(RouteFence {
        device_uuid: DeviceUuid::new(bytes(route.device_uuid)?)?,
        boot_uuid: BootUuid::new(bytes(route.boot_uuid)?)?,
        connection_uuid: ConnectionUuid::new(bytes(route.connection_uuid)?)?,
        server_epoch_uuid: ServerEpochUuid::new(bytes(route.server_epoch_uuid)?)?,
        generation: route.generation,
    })
}

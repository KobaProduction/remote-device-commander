//! An old authenticated connection cannot replace a newer accepted route.
use remote_device_commander_application::{Device, LoopbackPort, StartTerminal, TerminalPort};
use remote_device_commander_domain::*;
struct NoEffects;
impl TerminalPort for NoEffects {
    fn start(&mut self, _: &StartTerminal) -> Result<TerminalSessionUuid, Error> {
        Err(Error::Io)
    }
}
impl LoopbackPort for NoEffects {
    fn open(&mut self, _: LoopbackTarget) -> Result<(), Error> {
        Err(Error::Io)
    }
}
fn route() -> Result<RouteFence, Error> {
    Ok(RouteFence {
        device_uuid: DeviceUuid::new([1; 16])?,
        boot_uuid: BootUuid::new([2; 16])?,
        connection_uuid: ConnectionUuid::new([3; 16])?,
        server_epoch_uuid: ServerEpochUuid::new([4; 16])?,
        generation: 1,
    })
}
#[test]
fn reconnect_rejects_stale_conflicts_and_previous_epochs() -> Result<(), Error> {
    let old = route()?;
    let mut device = Device::new(old, ProxyPolicy::default(), NoEffects, NoEffects);
    let new = RouteFence {
        connection_uuid: ConnectionUuid::new([5; 16])?,
        generation: 2,
        ..old
    };
    device.accept_authenticated_welcome(new)?;
    assert_eq!(
        device.accept_authenticated_welcome(old),
        Err(Error::StaleConnection)
    );
    assert_eq!(
        device.accept_authenticated_welcome(RouteFence {
            connection_uuid: ConnectionUuid::new([6; 16])?,
            ..new
        }),
        Err(Error::StaleConnection)
    );
    let restarted = RouteFence {
        server_epoch_uuid: ServerEpochUuid::new([7; 16])?,
        generation: 1,
        ..new
    };
    device.accept_authenticated_welcome(restarted)?;
    assert_eq!(
        device.accept_authenticated_welcome(new),
        Err(Error::StaleConnection)
    );
    assert_eq!(
        device.accept_authenticated_welcome(RouteFence {
            boot_uuid: BootUuid::new([8; 16])?,
            ..restarted
        }),
        Err(Error::StaleConnection)
    );
    Ok(())
}

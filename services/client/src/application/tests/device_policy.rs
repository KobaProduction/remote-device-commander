//! Denied device commands must never reach the OS or network adapter.
use remote_device_commander_application::{Device, LoopbackPort, StartTerminal, TerminalPort};
use remote_device_commander_domain::{
    BootUuid, ConnectionUuid, DeviceUuid, Error, LoopbackAddress, LoopbackTarget, ProxyPolicy,
    RouteFence, ServerEpochUuid, TerminalSessionUuid,
};
use std::num::NonZeroU16;

#[derive(Default)]
struct Effects {
    calls: usize,
}
impl TerminalPort for Effects {
    fn start(&mut self, _: &StartTerminal) -> Result<TerminalSessionUuid, Error> {
        self.calls += 1;
        TerminalSessionUuid::new([7; 16])
    }
}
impl LoopbackPort for Effects {
    fn open(&mut self, _: LoopbackTarget) -> Result<(), Error> {
        self.calls += 1;
        Ok(())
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
fn target() -> Result<LoopbackTarget, Error> {
    Ok(LoopbackTarget {
        address: LoopbackAddress::Ipv4,
        port: NonZeroU16::new(8080).ok_or(Error::InvalidArgument)?,
    })
}
#[test]
fn every_stale_fence_field_denies_before_terminal_io() -> Result<(), Error> {
    let active = route()?;
    let mutations = [
        RouteFence {
            device_uuid: DeviceUuid::new([9; 16])?,
            ..active
        },
        RouteFence {
            boot_uuid: BootUuid::new([9; 16])?,
            ..active
        },
        RouteFence {
            connection_uuid: ConnectionUuid::new([9; 16])?,
            ..active
        },
        RouteFence {
            server_epoch_uuid: ServerEpochUuid::new([9; 16])?,
            ..active
        },
        RouteFence {
            generation: 2,
            ..active
        },
        RouteFence {
            generation: 0,
            ..active
        },
    ];
    let command = StartTerminal {
        command: "echo owned-fixture".into(),
        shell: "sh".into(),
        working_directory: ".".into(),
    };
    for stale in mutations {
        let mut device = Device::new(
            active,
            ProxyPolicy::default(),
            Effects::default(),
            Effects::default(),
        );
        assert_eq!(
            device.start_terminal(stale, &command),
            Err(Error::StaleConnection)
        );
        let (terminal, http) = device.into_ports();
        assert_eq!((terminal.calls, http.calls), (0, 0));
    }
    Ok(())
}
#[test]
fn absent_opt_in_or_compiled_support_causes_zero_proxy_io() -> Result<(), Error> {
    for (compiled, opted_in) in [(true, false), (false, true), (false, false)] {
        let active = route()?;
        let mut device = Device::new(
            active,
            ProxyPolicy::at_startup(compiled, opted_in),
            Effects::default(),
            Effects::default(),
        );
        assert_eq!(
            device.open_proxy(active, target()?),
            Err(Error::CapabilityDisabled)
        );
        assert_eq!(device.into_ports().1.calls, 0);
    }
    Ok(())
}
#[test]
fn current_enabled_proxy_invokes_selected_target_once() -> Result<(), Error> {
    let active = route()?;
    let mut device = Device::new(
        active,
        ProxyPolicy::at_startup(true, true),
        Effects::default(),
        Effects::default(),
    );
    device.open_proxy(active, target()?)?;
    assert_eq!(device.into_ports().1.calls, 1);
    Ok(())
}
#[test]
fn enabled_proxy_still_rejects_stale_route_before_io() -> Result<(), Error> {
    let active = route()?;
    let mut device = Device::new(
        active,
        ProxyPolicy::at_startup(true, true),
        Effects::default(),
        Effects::default(),
    );
    assert_eq!(
        device.open_proxy(
            RouteFence {
                generation: 2,
                ..active
            },
            target()?
        ),
        Err(Error::StaleConnection)
    );
    assert_eq!(device.into_ports().1.calls, 0);
    Ok(())
}

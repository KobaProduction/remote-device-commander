//! A timeout is unknown execution, never proof that an external mutation did not run.
use rdc_client_application::{Device, LoopbackPort, StartTerminal, TerminalPort};
use rdc_client_domain::{
    BootUuid, ConnectionUuid, DeviceUuid, Error, LoopbackTarget, OperationUuid, ProxyPolicy,
    RouteFence, ServerEpochUuid, TerminalSessionUuid,
};
#[derive(Default)]
struct Port {
    calls: usize,
    fail_after_effect: bool,
}
impl TerminalPort for Port {
    fn start(&mut self, _: &StartTerminal) -> Result<TerminalSessionUuid, Error> {
        self.calls += 1;
        if self.fail_after_effect {
            Err(Error::Io)
        } else {
            TerminalSessionUuid::new([7; 16])
        }
    }
}
impl LoopbackPort for Port {
    fn open(&mut self, _: LoopbackTarget) -> Result<(), Error> {
        Err(Error::CapabilityDisabled)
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
fn command() -> StartTerminal {
    StartTerminal {
        command: "owned fixture".into(),
        shell: "sh".into(),
        working_directory: ".".into(),
    }
}
#[test]
fn identical_retransmission_returns_recorded_result_without_second_os_call() -> Result<(), Error> {
    let route = route()?;
    let mut device = Device::new(
        route,
        ProxyPolicy::default(),
        Port::default(),
        Port::default(),
    );
    let operation = OperationUuid::new([8; 16])?;
    let first = device.start_terminal_once(route, operation, &command())?;
    assert_eq!(
        device.start_terminal_once(route, operation, &command())?,
        first
    );
    let changed = StartTerminal {
        command: "changed".into(),
        ..command()
    };
    assert_eq!(
        device.start_terminal_once(route, operation, &changed),
        Err(Error::OperationConflict)
    );
    assert_eq!(device.into_ports().0.calls, 1);
    Ok(())
}
#[test]
fn unknown_os_outcome_is_retained_and_never_replayed() -> Result<(), Error> {
    let route = route()?;
    let mut device = Device::new(
        route,
        ProxyPolicy::default(),
        Port {
            calls: 0,
            fail_after_effect: true,
        },
        Port::default(),
    );
    let operation = OperationUuid::new([8; 16])?;
    for _ in 0..2 {
        assert_eq!(
            device.start_terminal_once(route, operation, &command()),
            Err(Error::OutcomeIndeterminate)
        );
    }
    assert_eq!(device.into_ports().0.calls, 1);
    Ok(())
}
#[test]
fn separate_identical_invocations_remain_separate() -> Result<(), Error> {
    let route = route()?;
    let mut device = Device::new(
        route,
        ProxyPolicy::default(),
        Port::default(),
        Port::default(),
    );
    for byte in [8, 9] {
        device.start_terminal_once(route, OperationUuid::new([byte; 16])?, &command())?;
    }
    assert_eq!(device.into_ports().0.calls, 2);
    Ok(())
}

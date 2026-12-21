//! A timeout is unknown execution, never proof that an external mutation did not run.
use remote_device_commander_application::{Device, LoopbackPort, StartTerminal, TerminalPort};
use remote_device_commander_domain::{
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
    let first = device.start_terminal_once(route, operation, 1, &command())?;
    assert_eq!(
        device.start_terminal_once(route, operation, 1, &command())?,
        first
    );
    let changed = StartTerminal {
        command: "changed".into(),
        ..command()
    };
    assert_eq!(
        device.start_terminal_once(route, operation, 1, &changed),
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
            device.start_terminal_once(route, operation, 1, &command()),
            Err(Error::OutcomeIndeterminate)
        );
    }
    assert_eq!(device.into_ports().0.calls, 1);
    Ok(())
}
#[test]
fn more_than_128_launches_do_not_exhaust_the_replay_history() -> Result<(), Error> {
    let route = route()?;
    let mut device = Device::new(
        route,
        ProxyPolicy::default(),
        Port::default(),
        Port::default(),
    );
    for number in 1_u64..=512 {
        let operation = OperationUuid::new(u128::from(number).to_be_bytes())?;
        device.start_terminal_once(route, operation, number, &command())?;
    }
    assert_eq!(
        device.start_terminal_once(
            route,
            OperationUuid::new(1_u128.to_be_bytes())?,
            1,
            &command()
        ),
        Err(Error::OutcomeIndeterminate)
    );
    assert_eq!(device.into_ports().0.calls, 512);
    Ok(())
}

#[test]
fn old_fences_and_missing_sequences_never_launch() -> Result<(), Error> {
    let old = route()?;
    let mut device = Device::new(
        old,
        ProxyPolicy::default(),
        Port::default(),
        Port::default(),
    );
    let operation = OperationUuid::new([8; 16])?;
    assert_eq!(
        device.start_terminal_once(old, operation, 0, &command()),
        Err(Error::InvalidArgument)
    );
    device.start_terminal_once(old, operation, 2, &command())?;
    device.accept_authenticated_welcome(old)?;
    device.start_terminal_once(old, operation, 2, &command())?;
    assert_eq!(
        device.start_terminal_once(old, OperationUuid::new([9; 16])?, 1, &command()),
        Err(Error::OutcomeIndeterminate)
    );
    assert_eq!(
        device.start_terminal_once(old, operation, 3, &command()),
        Err(Error::OperationConflict)
    );
    let replacement = RouteFence {
        connection_uuid: ConnectionUuid::new([6; 16])?,
        generation: 2,
        ..old
    };
    device.accept_authenticated_welcome(replacement)?;
    assert_eq!(
        device.start_terminal_once(old, operation, 2, &command()),
        Err(Error::StaleConnection)
    );
    device.start_terminal_once(replacement, OperationUuid::new([10; 16])?, 1, &command())?;
    assert_eq!(device.into_ports().0.calls, 2);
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
    for (sequence, byte) in [(1, 8), (2, 9)] {
        device.start_terminal_once(route, OperationUuid::new([byte; 16])?, sequence, &command())?;
    }
    assert_eq!(device.into_ports().0.calls, 2);
    Ok(())
}

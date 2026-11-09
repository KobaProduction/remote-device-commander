//! Client application port-contract tests.

use rdc_client_application::{
    error::{ApplicationError, PortError},
    ports::{PortFuture, SessionStore, TransferStore},
    use_cases::{SessionTracking, TransferTracking},
};
use rdc_client_domain::{
    error::DomainError,
    ids::{BootId, DeviceId, SessionId, TransferId},
    terminal::{SessionStatus, TerminalSession},
    transfer::{Transfer, TransferStatus},
};
use std::{
    future::Future,
    pin::pin,
    sync::Mutex,
    task::{Context, Poll, Waker},
};

fn run<F: Future>(future: F) -> F::Output {
    let mut pinned = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    match pinned.as_mut().poll(&mut context) {
        Poll::Ready(result) => result,
        Poll::Pending => panic!("in-memory future unexpectedly pending"),
    }
}
fn session_id() -> SessionId {
    "00000000-0000-0000-0000-000000000001"
        .parse()
        .unwrap_or_else(|e| panic!("{e}"))
}
fn device_id() -> DeviceId {
    "00000000-0000-0000-0000-000000000002"
        .parse()
        .unwrap_or_else(|e| panic!("{e}"))
}
fn boot_id() -> BootId {
    "00000000-0000-0000-0000-000000000003"
        .parse()
        .unwrap_or_else(|e| panic!("{e}"))
}
fn transfer_id() -> TransferId {
    "00000000-0000-0000-0000-000000000004"
        .parse()
        .unwrap_or_else(|e| panic!("{e}"))
}

struct FakeSessions(Mutex<TerminalSession>);
impl SessionStore for FakeSessions {
    fn get(&self, id: SessionId) -> PortFuture<'_, Result<Option<TerminalSession>, PortError>> {
        let result = self
            .0
            .lock()
            .map_err(|_| PortError::Unavailable)
            .map(|session| (session.id() == id).then(|| session.clone()));
        Box::pin(std::future::ready(result))
    }
    fn compare_and_swap(
        &self,
        previous: TerminalSession,
        updated: TerminalSession,
    ) -> PortFuture<'_, Result<(), PortError>> {
        let result = self
            .0
            .lock()
            .map_err(|_| PortError::Unavailable)
            .and_then(|mut current| {
                if *current != previous {
                    return Err(PortError::Conflict);
                }
                *current = updated;
                Ok(())
            });
        Box::pin(std::future::ready(result))
    }
}
struct FakeTransfers(Mutex<Transfer>);
impl TransferStore for FakeTransfers {
    fn get(&self, id: TransferId) -> PortFuture<'_, Result<Option<Transfer>, PortError>> {
        let result = self
            .0
            .lock()
            .map_err(|_| PortError::Unavailable)
            .map(|transfer| (transfer.id() == id).then(|| transfer.clone()));
        Box::pin(std::future::ready(result))
    }
    fn compare_and_swap(
        &self,
        previous: Transfer,
        updated: Transfer,
    ) -> PortFuture<'_, Result<(), PortError>> {
        let result = self
            .0
            .lock()
            .map_err(|_| PortError::Unavailable)
            .and_then(|mut current| {
                if *current != previous {
                    return Err(PortError::Conflict);
                }
                *current = updated;
                Ok(())
            });
        Box::pin(std::future::ready(result))
    }
}

#[test]
fn terminal_tracking_preserves_cursors_and_exit_state() {
    let fake = FakeSessions(Mutex::new(TerminalSession::starting(
        session_id(),
        device_id(),
        boot_id(),
    )));
    let tracking = SessionTracking { sessions: &fake };
    assert_eq!(
        run(tracking.append_output(session_id(), 0, 1)),
        Err(ApplicationError::Domain(DomainError::InvalidTransition))
    );
    assert_eq!(
        run(tracking.started(session_id())).map(|s| s.status()),
        Ok(SessionStatus::Running)
    );
    assert_eq!(
        run(tracking.append_output(session_id(), 0, 3)).map(|s| s.output_cursor()),
        Ok(3)
    );
    assert_eq!(
        run(tracking.append_output(session_id(), 0, 3)).map(|s| s.output_cursor()),
        Ok(3)
    );
    assert_eq!(
        run(tracking.append_output(session_id(), 4, 1)),
        Err(ApplicationError::Domain(DomainError::InvalidProgress))
    );
    assert_eq!(
        run(tracking.exited(session_id(), 0)).map(|s| s.status()),
        Ok(SessionStatus::Exited(0))
    );
    assert_eq!(
        run(tracking.append_output(session_id(), 3, 1)).map(|s| s.output_cursor()),
        Ok(4)
    );
}

#[test]
fn transfer_tracking_is_contiguous_and_replay_safe() {
    let fake = FakeTransfers(Mutex::new(Transfer::prepared(transfer_id(), 5)));
    let tracking = TransferTracking { transfers: &fake };
    assert_eq!(
        run(tracking.started(transfer_id())).map(|t| t.status()),
        Ok(TransferStatus::Active)
    );
    assert_eq!(
        run(tracking.acknowledged(transfer_id(), 0, 2)).map(|t| t.offset()),
        Ok(2)
    );
    assert_eq!(
        run(tracking.acknowledged(transfer_id(), 0, 2)).map(|t| t.offset()),
        Ok(2)
    );
    assert_eq!(
        run(tracking.acknowledged(transfer_id(), 1, 3)),
        Err(ApplicationError::Domain(DomainError::InvalidProgress))
    );
    assert_eq!(
        run(tracking.acknowledged(transfer_id(), 2, 3)).map(|t| t.status()),
        Ok(TransferStatus::Completed)
    );
}

#[test]
fn process_request_debug_redacts_command_text() {
    use rdc_client_application::ports::StartTerminal;
    let request = StartTerminal {
        session: session_id(),
        shell: "default".to_owned(),
        command: "do-not-record-this-secret".to_owned(),
    };
    let rendered = format!("{request:?}");
    assert!(rendered.contains("<redacted>"));
    assert!(!rendered.contains("do-not-record-this-secret"));
}

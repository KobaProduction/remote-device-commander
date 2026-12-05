//! Typed device command routing over the authenticated transport-agnostic connection.
use crate::{
    device_transport::{FrameHandler, HandlerFuture, TransportError},
    telemetry::device::{self, ClientCommandMetrics},
};
use rdc_protocol_wire::v1;
use rdc_server_application::{
    control::{OutputSnapshot, StartRequest, TerminalCommandPort},
    routing::ConnectionLease,
    terminals::{
        CurrentTerminalRoute, TerminalError, TerminalFuture, TerminalReader, TerminalSession,
        TerminalState,
    },
};
use rdc_server_domain::route::TerminalSessionUuid;
use tracing::Instrument as _;

/// Command routing failures, kept separate from authenticated frame errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GatewayIssueError {
    /// There is no matching connected device or the outbound queue is closed.
    Unavailable,
    /// The device already has the maximum number of outstanding operations.
    ResourceExhausted,
    /// The command may have reached the device; it must not be retried automatically.
    OutcomeIndeterminate,
}
impl std::fmt::Display for GatewayIssueError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Unavailable => "device connection unavailable",
            Self::ResourceExhausted => "too many outstanding device operations",
            Self::OutcomeIndeterminate => "device operation outcome is indeterminate",
        })
    }
}
impl std::error::Error for GatewayIssueError {}

struct CommandReply {
    result: v1::CommandResult,
    trace_context: Option<v1::TraceContext>,
}

struct DeviceRoute {
    lease: ConnectionLease,
    outgoing: tokio::sync::mpsc::Sender<v1::Envelope>,
    pending: std::collections::HashMap<uuid::Uuid, tokio::sync::oneshot::Sender<CommandReply>>,
    input_lock: std::sync::Arc<tokio::sync::Mutex<()>>,
    launch_sequence: u64,
}

/// Routes commands only to the currently authenticated device connection.
#[cfg_attr(test, derive(Default))]
pub struct DeviceCommandGateway {
    routes: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<uuid::Uuid, DeviceRoute>>>,
    authority: Option<std::sync::Arc<dyn CurrentTerminalRoute>>,
    client_metrics: ClientCommandMetrics,
}
struct PendingCleanup {
    routes: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<uuid::Uuid, DeviceRoute>>>,
    lease: ConnectionLease,
    operation_uuid: uuid::Uuid,
}
impl Drop for PendingCleanup {
    fn drop(&mut self) {
        if let Ok(mut routes) = self.routes.lock()
            && let Some(route) = routes.get_mut(&self.lease.device_uuid.value())
            && route.lease == self.lease
        {
            route.pending.remove(&self.operation_uuid);
        }
    }
}
impl DeviceCommandGateway {
    /// Requires current server-issued connection authority for production dispatch.
    #[must_use]
    pub fn new(authority: std::sync::Arc<dyn CurrentTerminalRoute>) -> Self {
        Self {
            routes: std::sync::Arc::default(),
            authority: Some(authority),
            client_metrics: ClientCommandMetrics::default(),
        }
    }
    /// Deliver one already authorized control-plane notification without
    /// inventing a mutating operation/reply identity. The caller has verified
    /// the device grant and the specific file/proxy consumer first.
    ///
    /// # Errors
    /// Rejects stale/absent routes or saturated bounded outbound queues.
    pub async fn notify(
        &self,
        lease: ConnectionLease,
        payload: v1::envelope::Payload,
    ) -> Result<(), GatewayIssueError> {
        if let Some(authority) = &self.authority
            && authority
                .current(lease.device_uuid)
                .await
                .map_err(|_| GatewayIssueError::Unavailable)?
                != Some(lease)
        {
            return Err(GatewayIssueError::Unavailable);
        }
        let frame = v1::Envelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            message_uuid: Some(wire_uuid(uuid::Uuid::new_v4())),
            fence: Some(route_fence(lease)),
            payload: Some(payload),
            ..Default::default()
        };
        rdc_protocol_wire::validate_envelope(&frame, rdc_protocol_wire::DecodeLimits::default())
            .map_err(|_| GatewayIssueError::Unavailable)?;
        let routes = self
            .routes
            .lock()
            .map_err(|_| GatewayIssueError::Unavailable)?;
        let route = routes
            .get(&lease.device_uuid.value())
            .filter(|route| route.lease == lease)
            .ok_or(GatewayIssueError::Unavailable)?;
        route
            .outgoing
            .try_send(frame)
            .map_err(|_| GatewayIssueError::Unavailable)
    }

    /// Issues a command and records a bounded, advisory native handler measurement.
    ///
    /// # Errors
    /// Reports admission failures and indeterminate delivery without replay.
    pub async fn issue(
        &self,
        lease: ConnectionLease,
        action: v1::command::Action,
    ) -> Result<v1::CommandResult, GatewayIssueError> {
        let operation = device::operation_name(&action);
        let span = tracing::info_span!(
            "rdc.device.command",
            operation,
            outcome = tracing::field::Empty,
            client_handler_duration_us = tracing::field::Empty,
            trace_context_echoed = tracing::field::Empty,
            otel.status_code = tracing::field::Empty,
        );
        async {
            let context = device::trace_context();
            match self.issue_inner(lease, action, context.clone()).await {
                Ok(reply) => {
                    self.client_metrics.record(
                        operation,
                        &reply.result,
                        context.as_ref(),
                        reply.trace_context.as_ref(),
                    );
                    Ok(reply.result)
                }
                Err(error) => {
                    tracing::Span::current().record(
                        "outcome",
                        match error {
                            GatewayIssueError::Unavailable => "unavailable",
                            GatewayIssueError::ResourceExhausted => "exhausted",
                            GatewayIssueError::OutcomeIndeterminate => "indeterminate",
                        },
                    );
                    tracing::Span::current().record("otel.status_code", "ERROR");
                    Err(error)
                }
            }
        }
        .instrument(span)
        .await
    }

    /// Sends a new operation and waits for its final reply on exactly this route.
    ///
    /// # Errors
    /// Returns unavailable if the route is missing or cannot queue the command,
    /// resource exhausted if too many commands are pending, and indeterminate
    /// if an already queued command loses its reply or exceeds the deadline.
    async fn issue_inner(
        &self,
        lease: ConnectionLease,
        mut action: v1::command::Action,
        trace_context: Option<v1::TraceContext>,
    ) -> Result<CommandReply, GatewayIssueError> {
        const MAX_PENDING_PER_DEVICE: usize = 64;
        const REPLY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

        if let Some(authority) = &self.authority
            && authority
                .current(lease.device_uuid)
                .await
                .map_err(|_| GatewayIssueError::Unavailable)?
                != Some(lease)
        {
            return Err(GatewayIssueError::Unavailable);
        }
        let operation_uuid = uuid::Uuid::new_v4();
        let response = {
            let mut routes = self
                .routes
                .lock()
                .map_err(|_| GatewayIssueError::Unavailable)?;
            let route = routes
                .get_mut(&lease.device_uuid.value())
                .filter(|route| route.lease == lease)
                .ok_or(GatewayIssueError::Unavailable)?;
            if route.pending.len() >= MAX_PENDING_PER_DEVICE {
                return Err(GatewayIssueError::ResourceExhausted);
            }
            // Allocate under the same lock as outbound admission, so sequence
            // order is the order observed on the reliable control channel.
            if let v1::command::Action::StartTerminal(start) = &mut action {
                route.launch_sequence = route
                    .launch_sequence
                    .checked_add(1)
                    .ok_or(GatewayIssueError::ResourceExhausted)?;
                start.launch_sequence = route.launch_sequence;
            }
            let (reply, response) = tokio::sync::oneshot::channel();
            route.pending.insert(operation_uuid, reply);
            let command = v1::Envelope {
                version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
                message_uuid: Some(wire_uuid(uuid::Uuid::new_v4())),
                fence: Some(route_fence(lease)),
                operation_uuid: Some(wire_uuid(operation_uuid)),
                trace_context,
                payload: Some(v1::envelope::Payload::Command(Box::new(v1::Command {
                    action: Some(action),
                }))),
            };
            if route.outgoing.try_send(command).is_err() {
                route.pending.remove(&operation_uuid);
                return Err(GatewayIssueError::Unavailable);
            }
            response
        };
        let _cleanup = PendingCleanup {
            routes: self.routes.clone(),
            lease,
            operation_uuid,
        };
        match tokio::time::timeout(REPLY_TIMEOUT, response).await {
            Ok(Ok(reply)) => Ok(reply),
            Ok(Err(_)) | Err(_) => Err(GatewayIssueError::OutcomeIndeterminate),
        }
    }
}
impl FrameHandler for DeviceCommandGateway {
    fn attached(
        &self,
        lease: ConnectionLease,
        outgoing: tokio::sync::mpsc::Sender<v1::Envelope>,
    ) -> HandlerFuture<'_> {
        Box::pin(async move {
            let mut routes = self
                .routes
                .lock()
                .map_err(|_| TransportError::Unavailable)?;
            let key = lease.device_uuid.value();
            if routes.get(&key).is_some_and(|old| {
                old.lease == lease
                    || (old.lease.server_epoch_uuid == lease.server_epoch_uuid
                        && old.lease.generation >= lease.generation)
            }) {
                return Err(TransportError::Unauthenticated);
            }
            routes.insert(
                key,
                DeviceRoute {
                    lease,
                    outgoing,
                    pending: std::collections::HashMap::new(),
                    input_lock: std::sync::Arc::default(),
                    launch_sequence: 0,
                },
            );
            Ok(())
        })
    }
    fn received(&self, lease: ConnectionLease, frame: v1::Envelope) -> HandlerFuture<'_> {
        Box::pin(async move {
            if frame.fence.as_ref() != Some(&route_fence(lease)) {
                return Err(TransportError::InvalidFrame);
            }
            let operation = frame
                .operation_uuid
                .as_ref()
                .and_then(|value| uuid::Uuid::from_slice(&value.value).ok())
                .ok_or(TransportError::InvalidFrame)?;
            let mut routes = self
                .routes
                .lock()
                .map_err(|_| TransportError::Unavailable)?;
            let route = routes
                .get_mut(&lease.device_uuid.value())
                .filter(|route| route.lease == lease)
                .ok_or(TransportError::Unavailable)?;
            match frame.payload {
                Some(v1::envelope::Payload::CommandAccepted(accepted))
                    if matches!(
                        v1::OperationState::try_from(accepted.state),
                        Ok(v1::OperationState::Accepted | v1::OperationState::Running)
                    ) =>
                {
                    Ok(())
                }
                Some(v1::envelope::Payload::CommandResult(result))
                    if matches!(
                        v1::OperationState::try_from(result.state),
                        Ok(v1::OperationState::Completed
                            | v1::OperationState::Failed
                            | v1::OperationState::Cancelled
                            | v1::OperationState::Indeterminate)
                    ) =>
                {
                    if let Some(sender) = route.pending.remove(&operation) {
                        let _ = sender.send(CommandReply {
                            result: *result,
                            trace_context: frame.trace_context,
                        });
                    }
                    Ok(())
                }
                _ => Err(TransportError::InvalidFrame),
            }
        })
    }
    fn detached(&self, lease: ConnectionLease) -> HandlerFuture<'_> {
        Box::pin(async move {
            let mut routes = self
                .routes
                .lock()
                .map_err(|_| TransportError::Unavailable)?;
            let key = lease.device_uuid.value();
            if routes.get(&key).is_some_and(|route| route.lease == lease) {
                routes.remove(&key);
            }
            Ok(())
        })
    }
}
fn terminal_view(value: &v1::TerminalSession) -> Result<TerminalSession, TerminalError> {
    let id = value
        .terminal_session_uuid
        .as_ref()
        .ok_or(TerminalError::Unavailable)?;
    let uuid = uuid::Uuid::from_slice(&id.value).map_err(|_| TerminalError::Unavailable)?;
    let terminal_session_uuid =
        TerminalSessionUuid::new(uuid).map_err(|_| TerminalError::Unavailable)?;
    let state =
        match v1::TerminalState::try_from(value.state).map_err(|_| TerminalError::Unavailable)? {
            v1::TerminalState::Running if value.exit_code.is_none() => TerminalState::Running,
            v1::TerminalState::Exited if value.exit_code.is_some() => TerminalState::Exited,
            v1::TerminalState::Terminated => TerminalState::Terminated,
            _ => return Err(TerminalError::Unavailable),
        };
    if value.retained_base > value.output_end {
        return Err(TerminalError::Unavailable);
    }
    Ok(TerminalSession {
        terminal_session_uuid,
        os_pid: value.os_pid,
        state,
        retained_base: value.retained_base,
        output_end: value.output_end,
        exit_code: value.exit_code,
        input_sequence: value.input_sequence,
        output_complete: value.output_complete,
    })
}

fn command_error(error: GatewayIssueError) -> TerminalError {
    match error {
        GatewayIssueError::OutcomeIndeterminate => TerminalError::OutcomeIndeterminate,
        GatewayIssueError::Unavailable => TerminalError::DeviceUnavailable,
        GatewayIssueError::ResourceExhausted => TerminalError::ResourceExhausted,
    }
}

fn final_result(result: v1::CommandResult) -> Result<v1::command_result::Result, TerminalError> {
    if result.state == i32::from(v1::OperationState::Indeterminate) {
        return Err(TerminalError::OutcomeIndeterminate);
    }
    if result.state != i32::from(v1::OperationState::Completed) {
        return Err(match result.result {
            Some(v1::command_result::Result::Failure(failure)) => terminal_failure(&failure),
            _ => TerminalError::Unavailable,
        });
    }
    result.result.ok_or(TerminalError::Unavailable)
}

fn terminal_failure(failure: &v1::Failure) -> TerminalError {
    use v1::ErrorCode;
    match ErrorCode::try_from(failure.code) {
        Ok(ErrorCode::InvalidArgument) => TerminalError::InvalidInput,
        Ok(ErrorCode::NotFound | ErrorCode::AccessDenied) => TerminalError::NotFound,
        Ok(ErrorCode::SessionNotFound) => TerminalError::SessionNotFound,
        Ok(ErrorCode::DeviceUnavailable | ErrorCode::StaleConnection) => {
            TerminalError::DeviceUnavailable
        }
        Ok(ErrorCode::CapabilityDisabled) => TerminalError::CapabilityDisabled,
        Ok(ErrorCode::ResourceExhausted) => TerminalError::ResourceExhausted,
        Ok(ErrorCode::OperationConflict) => TerminalError::OperationConflict,
        Ok(ErrorCode::OutcomeIndeterminate) => TerminalError::OutcomeIndeterminate,
        Ok(ErrorCode::CursorGap) => match &failure.detail {
            Some(v1::failure::Detail::CursorGap(gap))
                if gap.requested < gap.retained_base && gap.retained_base <= gap.end =>
            {
                TerminalError::CursorGap {
                    retained_base: gap.retained_base,
                    output_end: gap.end,
                }
            }
            _ => TerminalError::Unavailable,
        },
        _ => TerminalError::Unavailable,
    }
}

impl TerminalCommandPort for DeviceCommandGateway {
    fn start<'a>(
        &'a self,
        route: ConnectionLease,
        request: &'a StartRequest,
    ) -> TerminalFuture<'a, TerminalSession> {
        Box::pin(async move {
            let reply = self
                .issue(
                    route,
                    v1::command::Action::StartTerminal(Box::new(v1::StartTerminal {
                        command: request.command.clone(),
                        shell: request.shell.clone(),
                        working_directory: request.working_directory.clone(),
                        initial_wait_ms: 0,
                        launch_sequence: 0, // Assigned atomically by issue().
                    })),
                )
                .await
                .map_err(command_error)?;
            match final_result(reply)? {
                v1::command_result::Result::Terminal(session) => terminal_view(&session),
                _ => Err(TerminalError::Unavailable),
            }
        })
    }
    fn read(
        &self,
        route: ConnectionLease,
        session: TerminalSessionUuid,
        cursor: u64,
        max_bytes: u32,
    ) -> TerminalFuture<'_, OutputSnapshot> {
        Box::pin(async move {
            let reply = self
                .issue(
                    route,
                    v1::command::Action::ReadTerminal(Box::new(v1::ReadTerminal {
                        terminal_session_uuid: Some(wire_uuid(session.value())),
                        reader_uuid: Some(wire_uuid(uuid::Uuid::new_v4())),
                        cursor,
                        max_bytes,
                        wait_ms: 0,
                    })),
                )
                .await
                .map_err(command_error)?;
            match final_result(reply)? {
                v1::command_result::Result::TerminalOutput(output)
                    if output.terminal_session_uuid.as_ref()
                        == Some(&wire_uuid(session.value()))
                        && output.offset == cursor
                        && output.retained_base <= output.offset
                        && output.data.len() <= max_bytes as usize
                        && output
                            .offset
                            .checked_add(output.data.len() as u64)
                            .is_some_and(|end| end <= output.output_end) =>
                {
                    Ok(OutputSnapshot {
                        offset: output.offset,
                        data: output.data,
                        retained_base: output.retained_base,
                        output_end: output.output_end,
                    })
                }
                _ => Err(TerminalError::Unavailable),
            }
        })
    }
    fn write<'a>(
        &'a self,
        route: ConnectionLease,
        session: TerminalSessionUuid,
        input: &'a [u8],
    ) -> TerminalFuture<'a, ()> {
        Box::pin(async move {
            let input_lock = {
                let routes = self.routes.lock().map_err(|_| TerminalError::Unavailable)?;
                routes
                    .get(&route.device_uuid.value())
                    .filter(|value| value.lease == route)
                    .ok_or(TerminalError::DeviceUnavailable)?
                    .input_lock
                    .clone()
            };
            // Serialize input selection and delivery on this authenticated route.
            // Re-read the acknowledged sequence after reconnect or lost replies.
            let _guard = tokio::time::timeout(std::time::Duration::from_secs(3), input_lock.lock())
                .await
                .map_err(|_| TerminalError::ResourceExhausted)?;
            let current = TerminalReader::list(self, route)
                .await?
                .into_iter()
                .find(|value| value.terminal_session_uuid == session)
                .ok_or(TerminalError::SessionNotFound)?;
            if current.state != TerminalState::Running {
                return Err(TerminalError::SessionNotFound);
            }
            let sequence = current
                .input_sequence
                .ok_or(TerminalError::CapabilityDisabled)?
                .checked_add(1)
                .ok_or(TerminalError::ResourceExhausted)?;
            let reply = self
                .issue(
                    route,
                    v1::command::Action::WriteTerminal(Box::new(v1::WriteTerminal {
                        terminal_session_uuid: Some(wire_uuid(session.value())),
                        input: input.to_vec(),
                        input_sequence: sequence,
                    })),
                )
                .await
                .map_err(command_error)?;
            match final_result(reply)? {
                v1::command_result::Result::Acknowledged(_) => Ok(()),
                _ => Err(TerminalError::Unavailable),
            }
        })
    }

    fn terminate(
        &self,
        route: ConnectionLease,
        session: TerminalSessionUuid,
    ) -> TerminalFuture<'_, ()> {
        Box::pin(async move {
            let reply = self
                .issue(
                    route,
                    v1::command::Action::TerminateTerminal(Box::new(v1::TerminateTerminal {
                        terminal_session_uuid: Some(wire_uuid(session.value())),
                    })),
                )
                .await
                .map_err(command_error)?;
            match final_result(reply)? {
                v1::command_result::Result::Acknowledged(_) => Ok(()),
                _ => Err(TerminalError::Unavailable),
            }
        })
    }
}
impl TerminalReader for DeviceCommandGateway {
    fn list(&self, route: ConnectionLease) -> TerminalFuture<'_, Vec<TerminalSession>> {
        Box::pin(async move {
            let result = self
                .issue(
                    route,
                    v1::command::Action::ListTerminals(Box::new(v1::ListTerminals {})),
                )
                .await
                .map_err(|error| match error {
                    GatewayIssueError::OutcomeIndeterminate => TerminalError::OutcomeIndeterminate,
                    GatewayIssueError::Unavailable | GatewayIssueError::ResourceExhausted => {
                        TerminalError::DeviceUnavailable
                    }
                })?;
            if result.state == i32::from(v1::OperationState::Indeterminate) {
                return Err(TerminalError::OutcomeIndeterminate);
            }
            if result.state != i32::from(v1::OperationState::Completed) {
                return Err(TerminalError::Unavailable);
            }
            let Some(v1::command_result::Result::Terminals(list)) = result.result else {
                return Err(TerminalError::Unavailable);
            };
            // Four live consoles and four retained results; the history does
            // not consume negotiated active slots.
            if list.sessions.len() > 8 {
                return Err(TerminalError::Unavailable);
            }
            let sessions = list
                .sessions
                .iter()
                .map(terminal_view)
                .collect::<Result<Vec<_>, _>>()?;
            if sessions
                .iter()
                .filter(|session| session.state == TerminalState::Running)
                .count()
                > 4
            {
                return Err(TerminalError::Unavailable);
            }
            Ok(sessions)
        })
    }
}

fn wire_uuid(value: uuid::Uuid) -> v1::Uuid {
    v1::Uuid {
        value: value.as_bytes().to_vec(),
    }
}
fn route_fence(lease: ConnectionLease) -> v1::RouteFence {
    v1::RouteFence {
        device_uuid: Some(wire_uuid(lease.device_uuid.value())),
        boot_uuid: Some(wire_uuid(lease.boot_uuid.value())),
        connection_uuid: Some(wire_uuid(lease.connection_uuid.value())),
        server_epoch_uuid: Some(wire_uuid(lease.server_epoch_uuid.value())),
        generation: lease.generation,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use rdc_server_domain::{
        DeviceUuid,
        route::{ConnectionUuid, DeviceBootUuid, ServerEpochUuid},
    };
    use tokio::sync::mpsc;
    use uuid::Uuid;

    fn lease(generation: u64) -> Result<ConnectionLease, Box<dyn std::error::Error>> {
        Ok(ConnectionLease {
            device_uuid: DeviceUuid::new(Uuid::from_u128(1))?,
            boot_uuid: DeviceBootUuid::new(Uuid::from_u128(2))?,
            connection_uuid: ConnectionUuid::new(Uuid::from_u128(u128::from(generation) + 3))?,
            server_epoch_uuid: ServerEpochUuid::new(Uuid::from_u128(4))?,
            generation,
        })
    }

    #[tokio::test]
    async fn matches_a_final_reply_only_to_the_current_route_and_operation()
    -> Result<(), Box<dyn std::error::Error>> {
        let gateway = std::sync::Arc::new(DeviceCommandGateway::default());
        let current = lease(1)?;
        let (tx, mut outbound) = mpsc::channel(4);
        gateway.attached(current, tx).await?;
        let task_gateway = gateway.clone();
        let task = tokio::spawn(async move {
            task_gateway
                .issue(
                    current,
                    v1::command::Action::ListTerminals(Box::new(v1::ListTerminals {})),
                )
                .await
        });
        let request = tokio::time::timeout(std::time::Duration::from_secs(2), outbound.recv())
            .await?
            .ok_or("command was not sent")?;
        assert_eq!(request.fence, Some(route_fence(current)));
        let operation = request.operation_uuid.ok_or("missing operation UUID")?;
        let accepted = v1::Envelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            message_uuid: Some(wire_uuid(Uuid::new_v4())),
            fence: Some(route_fence(current)),
            operation_uuid: Some(operation.clone()),
            payload: Some(v1::envelope::Payload::CommandAccepted(
                v1::CommandAccepted {
                    state: v1::OperationState::Accepted.into(),
                },
            )),
            ..Default::default()
        };
        gateway.received(current, accepted).await?;
        assert!(!task.is_finished());
        let result = v1::CommandResult {
            handler_duration_us: None,
            state: v1::OperationState::Completed.into(),
            result: Some(v1::command_result::Result::Terminals(v1::TerminalList {
                sessions: vec![],
            })),
        };
        let response = v1::Envelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            message_uuid: Some(wire_uuid(Uuid::new_v4())),
            fence: Some(route_fence(current)),
            operation_uuid: Some(operation),
            payload: Some(v1::envelope::Payload::CommandResult(Box::new(result))),
            ..Default::default()
        };
        gateway.received(current, response).await?;
        let resolved = task.await??;
        assert!(matches!(
            resolved.result,
            Some(v1::command_result::Result::Terminals(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn launch_numbers_follow_queue_order_and_cannot_reset_on_same_lease()
    -> Result<(), Box<dyn std::error::Error>> {
        let gateway = std::sync::Arc::new(DeviceCommandGateway::default());
        let current = lease(1)?;
        let (sender, mut outbound) = mpsc::channel(4);
        gateway.attached(current, sender.clone()).await?;
        let mut operations = std::collections::BTreeSet::new();
        for expected in 1..=4 {
            let issuing = gateway.clone();
            let task = tokio::spawn(async move {
                issuing
                    .issue(
                        current,
                        v1::command::Action::StartTerminal(Box::new(v1::StartTerminal {
                            command: "echo fixture".into(),
                            launch_sequence: 999,
                            ..Default::default()
                        })),
                    )
                    .await
            });
            let sent = tokio::time::timeout(std::time::Duration::from_secs(2), outbound.recv())
                .await?
                .ok_or("missing launch")?;
            let Some(v1::envelope::Payload::Command(command)) = sent.payload else {
                return Err("wrong command".into());
            };
            let Some(v1::command::Action::StartTerminal(start)) = command.action else {
                return Err("wrong action".into());
            };
            assert_eq!(start.launch_sequence, expected);
            let operation = sent.operation_uuid.ok_or("missing operation UUID")?;
            assert!(operations.insert(operation.value.clone()));
            gateway
                .received(
                    current,
                    v1::Envelope {
                        version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
                        message_uuid: Some(wire_uuid(Uuid::new_v4())),
                        fence: Some(route_fence(current)),
                        operation_uuid: Some(operation),
                        payload: Some(v1::envelope::Payload::CommandResult(Box::new(
                            v1::CommandResult {
                                handler_duration_us: None,
                                state: v1::OperationState::Completed.into(),
                                result: Some(v1::command_result::Result::Acknowledged(
                                    v1::Empty {},
                                )),
                            },
                        ))),
                        ..Default::default()
                    },
                )
                .await?;
            task.await??;
            assert!(gateway.attached(current, sender.clone()).await.is_err());
        }
        Ok(())
    }

    #[tokio::test]
    async fn stale_disconnect_cannot_remove_replacement_connection()
    -> Result<(), Box<dyn std::error::Error>> {
        let gateway = DeviceCommandGateway::default();
        let original = lease(1)?;
        let replacement = lease(2)?;
        let (one, _rx) = mpsc::channel(1);
        let (two, mut receiver) = mpsc::channel(1);
        gateway.attached(original, one).await?;
        gateway.attached(replacement, two).await?;
        gateway.detached(original).await?;
        let future = gateway.issue(
            replacement,
            v1::command::Action::ListTerminals(Box::new(v1::ListTerminals {})),
        );
        let (outcome, request) = tokio::join!(
            tokio::time::timeout(std::time::Duration::from_millis(30), future),
            receiver.recv()
        );
        assert!(request.is_some());
        assert!(outcome.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn stale_response_cannot_resolve_a_replacement_operation()
    -> Result<(), Box<dyn std::error::Error>> {
        let gateway = std::sync::Arc::new(DeviceCommandGateway::default());
        let old = lease(1)?;
        let current = lease(2)?;
        let (old_sender, _old_receiver) = mpsc::channel(2);
        let (sender, mut outbound) = mpsc::channel(2);
        gateway.attached(old, old_sender).await?;
        gateway.attached(current, sender).await?;
        let task_gateway = gateway.clone();
        let operation = tokio::spawn(async move {
            task_gateway
                .issue(
                    current,
                    v1::command::Action::ListTerminals(Box::new(v1::ListTerminals {})),
                )
                .await
        });
        let sent = outbound.recv().await.ok_or("missing dispatched command")?;
        let operation_uuid = sent.operation_uuid.ok_or("missing operation ID")?;
        let reply = |lease: ConnectionLease| v1::Envelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            message_uuid: Some(wire_uuid(Uuid::new_v4())),
            fence: Some(route_fence(lease)),
            operation_uuid: Some(operation_uuid.clone()),
            payload: Some(v1::envelope::Payload::CommandResult(Box::new(
                v1::CommandResult {
                    handler_duration_us: None,
                    state: v1::OperationState::Completed.into(),
                    result: Some(v1::command_result::Result::Terminals(v1::TerminalList {
                        sessions: vec![],
                    })),
                },
            ))),
            ..Default::default()
        };
        assert_eq!(
            gateway.received(old, reply(old)).await.err(),
            Some(TransportError::Unavailable)
        );
        assert!(!operation.is_finished());
        gateway.received(current, reply(current)).await?;
        assert!(matches!(
            operation.await??.result,
            Some(v1::command_result::Result::Terminals(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn disconnect_of_current_route_marks_inflight_outcome_indeterminate()
    -> Result<(), Box<dyn std::error::Error>> {
        let gateway = std::sync::Arc::new(DeviceCommandGateway::default());
        let current = lease(1)?;
        let (sender, mut outbound) = mpsc::channel(2);
        gateway.attached(current, sender).await?;
        let task_gateway = gateway.clone();
        let operation = tokio::spawn(async move {
            task_gateway
                .issue(
                    current,
                    v1::command::Action::ListTerminals(Box::new(v1::ListTerminals {})),
                )
                .await
        });
        let sent = outbound.recv().await.ok_or("missing dispatched command")?;
        assert!(sent.operation_uuid.is_some());
        gateway.detached(current).await?;
        assert!(matches!(
            operation.await?,
            Err(GatewayIssueError::OutcomeIndeterminate)
        ));
        Ok(())
    }

    struct NoCurrentRoute;
    impl CurrentTerminalRoute for NoCurrentRoute {
        fn current(
            &self,
            _device: rdc_server_domain::DeviceUuid,
        ) -> rdc_server_application::PortFuture<'_, Option<ConnectionLease>> {
            Box::pin(async { Ok(None) })
        }
    }

    #[tokio::test]
    async fn revoked_route_cannot_dispatch_even_with_a_live_transport_queue()
    -> Result<(), Box<dyn std::error::Error>> {
        let gateway = DeviceCommandGateway::new(std::sync::Arc::new(NoCurrentRoute));
        let current = lease(1)?;
        let (tx, mut rx) = mpsc::channel(2);
        gateway.attached(current, tx).await?;
        let result = gateway
            .issue(
                current,
                v1::command::Action::ListTerminals(Box::new(v1::ListTerminals {})),
            )
            .await;
        assert_eq!(result, Err(GatewayIssueError::Unavailable));
        assert!(rx.try_recv().is_err());
        Ok(())
    }

    async fn reply(
        gateway: &DeviceCommandGateway,
        route: ConnectionLease,
        operation: Option<v1::Uuid>,
        result: v1::command_result::Result,
    ) -> Result<(), TransportError> {
        gateway
            .received(
                route,
                v1::Envelope {
                    version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
                    message_uuid: Some(wire_uuid(Uuid::new_v4())),
                    fence: Some(route_fence(route)),
                    operation_uuid: operation,
                    payload: Some(v1::envelope::Payload::CommandResult(Box::new(
                        v1::CommandResult {
                            handler_duration_us: None,
                            state: v1::OperationState::Completed.into(),
                            result: Some(result),
                        },
                    ))),
                    ..Default::default()
                },
            )
            .await
    }

    fn running_terminal(
        sid: TerminalSessionUuid,
        sequence: Option<u64>,
    ) -> v1::command_result::Result {
        v1::command_result::Result::Terminals(v1::TerminalList {
            sessions: vec![v1::TerminalSession {
                terminal_session_uuid: Some(wire_uuid(sid.value())),
                os_pid: 123,
                state: v1::TerminalState::Running.into(),
                retained_base: 0,
                output_end: 0,
                exit_code: None,
                input_sequence: sequence,
                output_complete: Some(false),
            }],
        })
    }

    #[tokio::test]
    async fn consecutive_identical_inputs_use_device_acknowledged_sequences()
    -> Result<(), Box<dyn std::error::Error>> {
        let gateway = std::sync::Arc::new(DeviceCommandGateway::default());
        let current = lease(2)?;
        let sid = TerminalSessionUuid::new(Uuid::from_u128(33))?;
        let (tx, mut rx) = mpsc::channel(4);
        gateway.attached(current, tx).await?;
        let task_gateway = gateway.clone();
        let task = tokio::spawn(async move {
            TerminalCommandPort::write(&*task_gateway, current, sid, b"fixture\n").await?;
            TerminalCommandPort::write(&*task_gateway, current, sid, b"fixture\n").await
        });
        let wait = std::time::Duration::from_secs(2);
        for sequence in [7, 8] {
            let query = tokio::time::timeout(wait, rx.recv())
                .await?
                .ok_or("missing list")?;
            reply(
                &gateway,
                current,
                query.operation_uuid,
                running_terminal(sid, Some(sequence)),
            )
            .await?;
            let input = tokio::time::timeout(wait, rx.recv())
                .await?
                .ok_or("missing input")?;
            let Some(v1::envelope::Payload::Command(command)) = input.payload else {
                return Err("expected command".into());
            };
            let Some(v1::command::Action::WriteTerminal(write)) = command.action else {
                return Err("expected terminal input".into());
            };
            assert_eq!(write.input_sequence, sequence + 1);
            assert_eq!(write.input, b"fixture\n");
            reply(
                &gateway,
                current,
                input.operation_uuid,
                v1::command_result::Result::Acknowledged(v1::Empty {}),
            )
            .await?;
        }
        tokio::time::timeout(wait, task).await???;
        Ok(())
    }

    #[tokio::test]
    async fn older_terminal_peer_without_sequence_rejects_input_before_dispatch()
    -> Result<(), Box<dyn std::error::Error>> {
        let gateway = std::sync::Arc::new(DeviceCommandGateway::default());
        let current = lease(1)?;
        let sid = TerminalSessionUuid::new(Uuid::from_u128(33))?;
        let (tx, mut rx) = mpsc::channel(2);
        gateway.attached(current, tx).await?;
        let task_gateway = gateway.clone();
        let task = tokio::spawn(async move {
            TerminalCommandPort::write(&*task_gateway, current, sid, b"fixture\n").await
        });
        let wait = std::time::Duration::from_secs(2);
        let query = tokio::time::timeout(wait, rx.recv())
            .await?
            .ok_or("missing list")?;
        reply(
            &gateway,
            current,
            query.operation_uuid,
            running_terminal(sid, None),
        )
        .await?;
        assert_eq!(
            tokio::time::timeout(wait, task).await??,
            Err(TerminalError::CapabilityDisabled)
        );
        assert!(rx.try_recv().is_err());
        Ok(())
    }

    #[tokio::test]
    async fn typed_terminal_reader_maps_a_final_device_response()
    -> Result<(), Box<dyn std::error::Error>> {
        let gateway = std::sync::Arc::new(DeviceCommandGateway::default());
        let current = lease(1)?;
        let (tx, mut rx) = mpsc::channel(2);
        gateway.attached(current, tx).await?;
        let reader = gateway.clone();
        let task = tokio::spawn(async move { TerminalReader::list(&*reader, current).await });
        let outgoing = rx.recv().await.ok_or("missing terminal query")?;
        let response = v1::Envelope {
            version: Some(v1::ProtocolVersion { major: 1, minor: 0 }),
            message_uuid: Some(wire_uuid(Uuid::new_v4())),
            fence: Some(route_fence(current)),
            operation_uuid: outgoing.operation_uuid,
            payload: Some(v1::envelope::Payload::CommandResult(Box::new(
                v1::CommandResult {
                    handler_duration_us: None,
                    state: v1::OperationState::Completed.into(),
                    result: Some(v1::command_result::Result::Terminals(v1::TerminalList {
                        sessions: vec![v1::TerminalSession {
                            terminal_session_uuid: Some(wire_uuid(Uuid::from_u128(33))),
                            os_pid: 42,
                            state: v1::TerminalState::Exited.into(),
                            retained_base: 0,
                            output_end: 10,
                            exit_code: Some(0),
                            input_sequence: None,
                            output_complete: None,
                        }],
                    })),
                },
            ))),
            ..Default::default()
        };
        gateway.received(current, response).await?;
        let sessions = task.await??;
        assert_eq!(sessions.len(), 1);
        assert_eq!(
            sessions[0].terminal_session_uuid.value(),
            Uuid::from_u128(33)
        );
        assert_eq!(sessions[0].os_pid, 42);
        assert_eq!(sessions[0].state, TerminalState::Exited);
        Ok(())
    }
}

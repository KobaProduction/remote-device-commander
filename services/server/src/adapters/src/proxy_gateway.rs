//! Authorized, caller-bound proxy routes and bounded HTTP/MCP relay.
use crate::{
    device_gateway::{DeviceCommandGateway, GatewayIssueError},
    device_transport::DataChannelAdmissions,
};
use rdc_protocol_wire::v1;
use rdc_server_application::{
    AccessGrantRepository,
    proxy::{
        ProxyBody, ProxyBodyFuture, ProxyError, ProxyFuture, ProxyPort, ProxyRequestInput,
        ProxyResponse, ProxyStreamResponse,
    },
    routing::ConnectionLease,
};
use rdc_server_domain::{DeviceUuid, GrantIncarnation, PrincipalRef, route::ProxySessionUuid};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const MAX_ROUTES_PER_DEVICE: usize = 4;
const MAX_RESPONSE_BYTES: usize = 1_048_576;

#[derive(Clone)]
struct SavedRoute {
    lease: ConnectionLease,
    caller: PrincipalRef,
    port: u16,
    base_path: String,
}

impl SavedRoute {
    fn matches_reuse(
        &self,
        caller: &PrincipalRef,
        route: ConnectionLease,
        port: u16,
        base_path: &str,
    ) -> bool {
        self.lease == route
            && &self.caller == caller
            && self.port == port
            && self.base_path == base_path
    }
}

/// Volatile per-device HTTP route registry; this is **not** authority
/// derived from a client-supplied route UUID.
pub struct ProxyGateway {
    gateway: Arc<DeviceCommandGateway>,
    data: Arc<DataChannelAdmissions>,
    access: Arc<dyn AccessGrantRepository>,
    routes: Mutex<BTreeMap<(DeviceUuid, ProxySessionUuid), SavedRoute>>,
    open_lock: tokio::sync::Mutex<()>,
}

fn issue_error(error: GatewayIssueError) -> ProxyError {
    match error {
        GatewayIssueError::Unavailable => ProxyError::DeviceUnavailable,
        GatewayIssueError::ResourceExhausted => ProxyError::ResourceExhausted,
        GatewayIssueError::OutcomeIndeterminate => ProxyError::OutcomeIndeterminate,
    }
}

fn wire_uuid(uuid: uuid::Uuid) -> v1::Uuid {
    v1::Uuid {
        value: uuid.as_bytes().to_vec(),
    }
}

impl ProxyGateway {
    /// Combine the existing authenticated control, data admissions and grant store.
    #[must_use]
    pub fn new(
        gateway: Arc<DeviceCommandGateway>,
        data: Arc<DataChannelAdmissions>,
        access: Arc<dyn AccessGrantRepository>,
    ) -> Self {
        Self {
            gateway,
            data,
            access,
            routes: Mutex::new(BTreeMap::new()),
            open_lock: tokio::sync::Mutex::new(()),
        }
    }

    async fn capture_grant(
        &self,
        caller: &PrincipalRef,
        route: ConnectionLease,
    ) -> Result<GrantIncarnation, ProxyError> {
        self.access
            .active_incarnation(caller, route.device_uuid)
            .await
            .map_err(|_| ProxyError::Unavailable)?
            .ok_or(ProxyError::NotFound)
    }

    async fn verify_caller(
        &self,
        caller: &PrincipalRef,
        route: ConnectionLease,
        incarnation: GrantIncarnation,
    ) -> Result<(), ProxyError> {
        if self.capture_grant(caller, route).await? == incarnation {
            Ok(())
        } else {
            Err(ProxyError::NotFound)
        }
    }

    async fn open_owned(
        &self,
        caller: &PrincipalRef,
        route: ConnectionLease,
        port: u16,
        base_path: &str,
    ) -> Result<ProxySessionUuid, ProxyError> {
        let incarnation = self.capture_grant(caller, route).await?;
        let _opening = self.open_lock.lock().await;
        self.verify_caller(caller, route, incarnation).await?;
        {
            let mut routes = self.routes.lock().map_err(|_| ProxyError::Unavailable)?;
            routes.retain(|(device, _), item| *device != route.device_uuid || item.lease == route);
            if let Some(((_, session), _)) = routes.iter().find(|((device, _), item)| {
                *device == route.device_uuid && item.matches_reuse(caller, route, port, base_path)
            }) {
                return Ok(*session);
            }
            if routes
                .keys()
                .filter(|(device, _)| *device == route.device_uuid)
                .count()
                >= MAX_ROUTES_PER_DEVICE
            {
                return Err(ProxyError::ResourceExhausted);
            }
        }
        let response = self
            .gateway
            .issue(
                route,
                v1::command::Action::OpenProxy(Box::new(v1::OpenProxy {
                    address: v1::LoopbackAddress::Ipv4.into(),
                    port: u32::from(port),
                    base_path: base_path.to_owned(),
                })),
            )
            .await
            .map_err(issue_error)?;
        if response.state == i32::from(v1::OperationState::Indeterminate) {
            return Err(ProxyError::OutcomeIndeterminate);
        }
        if response.state != i32::from(v1::OperationState::Completed) {
            return Err(ProxyError::CapabilityDisabled);
        }
        let Some(v1::command_result::Result::Proxy(session)) = response.result else {
            return Err(ProxyError::Unavailable);
        };
        if session.address != i32::from(v1::LoopbackAddress::Ipv4)
            || session.port != u32::from(port)
            || session.base_path != base_path
        {
            return Err(ProxyError::Unavailable);
        }
        let id = session
            .proxy_session_uuid
            .and_then(|id| uuid::Uuid::from_slice(&id.value).ok())
            .ok_or(ProxyError::Unavailable)?;
        let id = ProxySessionUuid::new(id).map_err(|_| ProxyError::Unavailable)?;
        {
            let mut routes = self.routes.lock().map_err(|_| ProxyError::Unavailable)?;
            if routes
                .keys()
                .filter(|(device, _)| *device == route.device_uuid)
                .count()
                >= MAX_ROUTES_PER_DEVICE
            {
                return Err(ProxyError::ResourceExhausted);
            }
            routes.insert(
                (route.device_uuid, id),
                SavedRoute {
                    lease: route,
                    caller: caller.clone(),
                    port,
                    base_path: base_path.to_owned(),
                },
            );
        }
        self.verify_caller(caller, route, incarnation)
            .await
            .map_err(|_| ProxyError::OutcomeIndeterminate)?;
        Ok(id)
    }

    fn owned_route(
        &self,
        caller: &PrincipalRef,
        route: ConnectionLease,
        session: ProxySessionUuid,
    ) -> Result<(), ProxyError> {
        let routes = self.routes.lock().map_err(|_| ProxyError::Unavailable)?;
        let existing = routes
            .get(&(route.device_uuid, session))
            .ok_or(ProxyError::NotFound)?;
        if existing.lease != route || &existing.caller != caller {
            return Err(ProxyError::NotFound);
        }
        Ok(())
    }

    async fn request_owned(
        &self,
        caller: &PrincipalRef,
        route: ConnectionLease,
        input: ProxyRequestInput,
    ) -> Result<ProxyResponse, ProxyError> {
        self.owned_route(caller, route, input.session)?;
        let incarnation = self.capture_grant(caller, route).await?;
        let stream = uuid::Uuid::new_v4();
        let request = request_frame(input, stream, false);
        let result = self
            .request_started(caller, route, incarnation, request)
            .await;
        if result.is_err() {
            self.data.cancel_http(route, stream, Instant::now());
        }
        result
    }

    /// Attach a public HTTP reader to an independently cancellable data-WSS
    /// stream without buffering an unlimited MCP/SSE response.
    async fn request_stream_owned(
        &self,
        caller: &PrincipalRef,
        route: ConnectionLease,
        input: ProxyRequestInput,
    ) -> Result<ProxyStreamResponse, ProxyError> {
        self.owned_route(caller, route, input.session)?;
        let incarnation = self.capture_grant(caller, route).await?;
        let stream = uuid::Uuid::new_v4();
        let request = request_frame(input, stream, true);
        let (wake, demand, events) = self
            .data
            .request_http(route, request, Instant::now())
            .map_err(|_| ProxyError::ResourceExhausted)?;
        let mut reader = StreamingHttp {
            events,
            data: self.data.clone(),
            access: self.access.clone(),
            caller: caller.clone(),
            incarnation,
            route,
            stream,
            timeout: self.data.policy().http_stream_timeout,
            permission_check: tokio::time::interval(Duration::from_secs(3)),
            finished: false,
        };
        if wake {
            self.gateway
                .notify(route, v1::envelope::Payload::DataChannelDemand(demand))
                .await
                .map_err(issue_error)?;
        }
        let (status, headers) = reader.head().await?;
        self.data
            .grant_http_credit(route, stream, crate::device_transport::CHUNK_BYTES)
            .map_err(|_| ProxyError::Unavailable)?;
        Ok(ProxyStreamResponse {
            status,
            headers,
            body: Box::new(reader),
        })
    }

    async fn request_started(
        &self,
        caller: &PrincipalRef,
        route: ConnectionLease,
        incarnation: GrantIncarnation,
        request: v1::RequestProxy,
    ) -> Result<ProxyResponse, ProxyError> {
        let (wake, demand, receiver) = self
            .data
            .request_http(route, request, Instant::now())
            .map_err(|_| ProxyError::ResourceExhausted)?;
        if wake {
            self.gateway
                .notify(route, v1::envelope::Payload::DataChannelDemand(demand))
                .await
                .map_err(issue_error)?;
        }
        receive_response(
            receiver,
            || async { self.verify_caller(caller, route, incarnation).await },
            self.data.policy().http_stream_timeout,
        )
        .await
    }

    async fn close_owned(
        &self,
        caller: &PrincipalRef,
        route: ConnectionLease,
        session: ProxySessionUuid,
    ) -> Result<(), ProxyError> {
        self.owned_route(caller, route, session)?;
        let incarnation = self.capture_grant(caller, route).await?;
        let result = self
            .gateway
            .issue(
                route,
                v1::command::Action::CloseProxy(Box::new(v1::CloseProxy {
                    proxy_session_uuid: Some(wire_uuid(session.value())),
                })),
            )
            .await
            .map_err(issue_error)?;
        if result.state != i32::from(v1::OperationState::Completed)
            || !matches!(
                result.result,
                Some(v1::command_result::Result::Acknowledged(_))
            )
        {
            return Err(ProxyError::Unavailable);
        }
        self.routes
            .lock()
            .map_err(|_| ProxyError::Unavailable)?
            .remove(&(route.device_uuid, session));
        self.verify_caller(caller, route, incarnation)
            .await
            .map_err(|_| ProxyError::OutcomeIndeterminate)?;
        Ok(())
    }
}

impl ProxyPort for ProxyGateway {
    fn open<'a>(
        &'a self,
        caller: &'a PrincipalRef,
        route: ConnectionLease,
        port: u16,
        base_path: &'a str,
    ) -> ProxyFuture<'a, ProxySessionUuid> {
        Box::pin(async move { self.open_owned(caller, route, port, base_path).await })
    }

    fn request<'a>(
        &'a self,
        caller: &'a PrincipalRef,
        route: ConnectionLease,
        input: ProxyRequestInput,
    ) -> ProxyFuture<'a, ProxyResponse> {
        Box::pin(async move { self.request_owned(caller, route, input).await })
    }

    fn request_stream<'a>(
        &'a self,
        caller: &'a PrincipalRef,
        route: ConnectionLease,
        input: ProxyRequestInput,
    ) -> ProxyFuture<'a, ProxyStreamResponse> {
        Box::pin(async move { self.request_stream_owned(caller, route, input).await })
    }

    fn close<'a>(
        &'a self,
        caller: &'a PrincipalRef,
        route: ConnectionLease,
        session: ProxySessionUuid,
    ) -> ProxyFuture<'a, ()> {
        Box::pin(async move { self.close_owned(caller, route, session).await })
    }
}

/// An owned external HTTP stream. Dropping it cancels only this proxy UUID
/// while the auxiliary WebSocket stays available to unrelated work.
struct StreamingHttp {
    events: tokio::sync::mpsc::Receiver<v1::ProxyEvent>,
    data: Arc<DataChannelAdmissions>,
    access: Arc<dyn AccessGrantRepository>,
    caller: PrincipalRef,
    incarnation: GrantIncarnation,
    route: ConnectionLease,
    stream: uuid::Uuid,
    timeout: Duration,
    permission_check: tokio::time::Interval,
    finished: bool,
}

impl Drop for StreamingHttp {
    fn drop(&mut self) {
        self.data
            .cancel_http(self.route, self.stream, Instant::now());
    }
}

impl StreamingHttp {
    async fn permitted(&self) -> Result<(), ProxyError> {
        if self
            .access
            .active_incarnation(&self.caller, self.route.device_uuid)
            .await
            .map_err(|_| ProxyError::Unavailable)?
            == Some(self.incarnation)
        {
            Ok(())
        } else {
            Err(ProxyError::NotFound)
        }
    }

    async fn receive(&mut self) -> Result<v1::ProxyEvent, ProxyError> {
        self.permitted().await?;
        let deadline = tokio::time::Instant::now() + self.timeout;
        loop {
            let event = tokio::select! {
                biased;
                () = tokio::time::sleep_until(deadline) => return Err(ProxyError::Unavailable),
                _ = self.permission_check.tick() => {
                    self.permitted().await?;
                    continue;
                }
                event = self.events.recv() => event.ok_or(ProxyError::Unavailable)?,
            };
            self.permitted().await?;
            return Ok(event);
        }
    }

    fn fail(&mut self, error: ProxyError) -> Result<Vec<u8>, ProxyError> {
        self.finished = true;
        self.data
            .cancel_http(self.route, self.stream, Instant::now());
        Err(error)
    }

    async fn head(&mut self) -> Result<(u16, Vec<(String, String)>), ProxyError> {
        let first = self.receive().await?;
        let Some(v1::proxy_event::Event::Head(head)) = first.event else {
            return Err(ProxyError::Unavailable);
        };
        let status = u16::try_from(head.status).map_err(|_| ProxyError::Unavailable)?;
        Ok((
            status,
            head.headers
                .into_iter()
                .map(|item| (item.name, item.value))
                .collect(),
        ))
    }

    async fn next_chunk(&mut self) -> Option<Result<Vec<u8>, ProxyError>> {
        if self.finished {
            return None;
        }
        let event = match self.receive().await {
            Ok(event) => event,
            Err(error) => return Some(self.fail(error)),
        };
        match event.event {
            Some(v1::proxy_event::Event::Body(body)) => {
                let Ok(size) = u32::try_from(body.data.len()) else {
                    return Some(self.fail(ProxyError::Unavailable));
                };
                if self
                    .data
                    .grant_http_credit(self.route, self.stream, size)
                    .is_err()
                {
                    return Some(self.fail(ProxyError::Unavailable));
                }
                Some(Ok(body.data))
            }
            Some(v1::proxy_event::Event::Complete(_)) => {
                self.finished = true;
                None
            }
            _ => Some(self.fail(ProxyError::Unavailable)),
        }
    }
}

impl ProxyBody for StreamingHttp {
    fn next(&mut self) -> ProxyBodyFuture<'_> {
        Box::pin(async move { self.next_chunk().await })
    }
}

/// Convert a typed proxy use case request into an individually addressed WSS
/// stream; the public HTTP path enables per-reader byte credit.
fn request_frame(
    input: ProxyRequestInput,
    stream: uuid::Uuid,
    streaming: bool,
) -> v1::RequestProxy {
    v1::RequestProxy {
        proxy_session_uuid: Some(wire_uuid(input.session.value())),
        stream_uuid: Some(wire_uuid(stream)),
        method: input.method,
        relative_path: input.path,
        headers: input
            .headers
            .into_iter()
            .map(|(name, value)| v1::Header { name, value })
            .collect(),
        body: input.body,
        end_of_body: true,
        stream_response: streaming,
    }
}

async fn receive_response<F, Fut>(
    mut frames: tokio::sync::mpsc::Receiver<v1::ProxyEvent>,
    mut authorized: F,
    idle_timeout: Duration,
) -> Result<ProxyResponse, ProxyError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(), ProxyError>>,
{
    let mut status = None;
    let mut headers = Vec::new();
    let mut bytes = Vec::new();
    let mut permission_check = tokio::time::interval(Duration::from_secs(3));
    authorized().await?;
    let mut deadline = tokio::time::Instant::now() + idle_timeout;
    loop {
        tokio::select! {
            biased;
            () = tokio::time::sleep_until(deadline) => return Err(ProxyError::Unavailable),
            _ = permission_check.tick() => authorized().await?,
            event = frames.recv() => {
                let event = event.ok_or(ProxyError::Unavailable)?;
                authorized().await?;
                deadline = tokio::time::Instant::now() + idle_timeout;
                match event.event.ok_or(ProxyError::Unavailable)? {
                    v1::proxy_event::Event::Head(head) if status.is_none() => {
                        let value = u16::try_from(head.status).map_err(|_| ProxyError::Unavailable)?;
                        status = Some(value);
                        headers = head.headers.into_iter().map(|h| (h.name, h.value)).collect();
                    }
                    v1::proxy_event::Event::Body(body) if status.is_some() => {
                        if body.offset != bytes.len() as u64
                            || body.data.len() > MAX_RESPONSE_BYTES.saturating_sub(bytes.len())
                        {
                            return Err(ProxyError::ResourceExhausted);
                        }
                        bytes.extend_from_slice(&body.data);
                    }
                    v1::proxy_event::Event::Complete(_) if status.is_some() => {
                        authorized().await?;
                        return Ok(ProxyResponse {
                            status: status.ok_or(ProxyError::Unavailable)?,
                            headers,
                            body: bytes,
                        });
                    }
                    _ => return Err(ProxyError::Unavailable),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(
        id: uuid::Uuid,
        stream: uuid::Uuid,
        content: v1::proxy_event::Event,
    ) -> v1::ProxyEvent {
        v1::ProxyEvent {
            proxy_session_uuid: Some(wire_uuid(id)),
            stream_uuid: Some(wire_uuid(stream)),
            event: Some(content),
        }
    }

    #[test]
    fn reusable_route_matches_exact_caller_device_fence_port_and_path()
    -> Result<(), Box<dyn std::error::Error>> {
        use rdc_server_domain::route::{ConnectionUuid, DeviceBootUuid, ServerEpochUuid};
        let route = ConnectionLease {
            device_uuid: DeviceUuid::new(uuid::Uuid::from_u128(1))?,
            boot_uuid: DeviceBootUuid::new(uuid::Uuid::from_u128(2))?,
            connection_uuid: ConnectionUuid::new(uuid::Uuid::from_u128(3))?,
            server_epoch_uuid: ServerEpochUuid::new(uuid::Uuid::from_u128(4))?,
            generation: 1,
        };
        let alice = PrincipalRef::new("issuer".into(), "alice".into())?;
        let bob = PrincipalRef::new("issuer".into(), "bob".into())?;
        let saved = SavedRoute {
            lease: route,
            caller: alice.clone(),
            port: 3000,
            base_path: "/".into(),
        };
        assert!(saved.matches_reuse(&alice, route, 3000, "/"));
        assert!(!saved.matches_reuse(&bob, route, 3000, "/"));
        assert!(!saved.matches_reuse(&alice, route, 3001, "/"));
        assert!(!saved.matches_reuse(&alice, route, 3000, "/other"));
        assert!(!saved.matches_reuse(
            &alice,
            ConnectionLease {
                generation: 2,
                ..route
            },
            3000,
            "/"
        ));
        Ok(())
    }

    #[tokio::test]
    async fn bounded_proxy_result_preserves_binary_status_and_content_type()
    -> Result<(), Box<dyn std::error::Error>> {
        let session = uuid::Uuid::new_v4();
        let stream = uuid::Uuid::new_v4();
        let (sender, receiver) = tokio::sync::mpsc::channel(4);
        sender
            .send(event(
                session,
                stream,
                v1::proxy_event::Event::Head(v1::ProxyResponseHead {
                    status: 200,
                    headers: vec![v1::Header {
                        name: "content-type".into(),
                        value: "application/json".into(),
                    }],
                }),
            ))
            .await?;
        sender
            .send(event(
                session,
                stream,
                v1::proxy_event::Event::Body(v1::ProxyBodyChunk {
                    offset: 0,
                    data: vec![0, 255, 128],
                }),
            ))
            .await?;
        sender
            .send(event(
                session,
                stream,
                v1::proxy_event::Event::Complete(v1::Empty {}),
            ))
            .await?;
        let response = receive_response(receiver, || async { Ok(()) }, Duration::from_mins(5))
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(response.status, 200);
        assert_eq!(
            response.headers,
            vec![("content-type".into(), "application/json".into())]
        );
        assert_eq!(response.body, vec![0, 255, 128]);
        Ok(())
    }

    #[tokio::test]
    async fn proxy_response_does_not_escape_after_authorization_revocation() {
        let session = uuid::Uuid::new_v4();
        let stream = uuid::Uuid::new_v4();
        let (sender, receiver) = tokio::sync::mpsc::channel(4);
        let _ = sender.try_send(event(
            session,
            stream,
            v1::proxy_event::Event::Head(v1::ProxyResponseHead {
                status: 200,
                headers: Vec::new(),
            }),
        ));
        let _ = sender.try_send(event(
            session,
            stream,
            v1::proxy_event::Event::Complete(v1::Empty {}),
        ));
        assert_eq!(
            receive_response(
                receiver,
                || async { Err(ProxyError::NotFound) },
                Duration::from_mins(5)
            )
            .await
            .err(),
            Some(ProxyError::NotFound)
        );
    }

    #[tokio::test]
    async fn silent_proxy_response_expires_even_when_access_checks_continue() {
        let (_sender, receiver) = tokio::sync::mpsc::channel(4);
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            receive_response(receiver, || async { Ok(()) }, Duration::from_millis(3300)),
        )
        .await;
        assert!(matches!(result, Ok(Err(ProxyError::Unavailable))));
    }

    #[tokio::test]
    async fn silent_proxy_response_detects_revocation_before_idle_timeout() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (_sender, receiver) = tokio::sync::mpsc::channel(4);
        let checks = AtomicUsize::new(0);
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            receive_response(
                receiver,
                || async {
                    if checks.fetch_add(1, Ordering::SeqCst) == 0 {
                        Ok(())
                    } else {
                        Err(ProxyError::NotFound)
                    }
                },
                Duration::from_mins(1),
            ),
        )
        .await;
        assert!(matches!(result, Ok(Err(ProxyError::NotFound))));
    }

    struct SwitchableAccess {
        allowed: std::sync::atomic::AtomicBool,
        generation: std::sync::atomic::AtomicUsize,
        checked: tokio::sync::Notify,
    }

    impl AccessGrantRepository for SwitchableAccess {
        fn count_granted<'a>(
            &'a self,
            _: &'a PrincipalRef,
        ) -> rdc_server_application::PortFuture<'a, u64> {
            Box::pin(async {
                Ok(u64::from(
                    self.allowed.load(std::sync::atomic::Ordering::SeqCst),
                ))
            })
        }

        fn granted_after<'a>(
            &'a self,
            _: &'a PrincipalRef,
            _: Option<DeviceUuid>,
            _: usize,
        ) -> rdc_server_application::PortFuture<'a, Vec<DeviceUuid>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn permits<'a>(
            &'a self,
            _: &'a PrincipalRef,
            _: DeviceUuid,
        ) -> rdc_server_application::PortFuture<'a, bool> {
            Box::pin(async {
                let allowed = self.allowed.load(std::sync::atomic::Ordering::SeqCst);
                self.checked.notify_one();
                Ok(allowed)
            })
        }

        fn active_incarnation<'a>(
            &'a self,
            principal: &'a PrincipalRef,
            device: DeviceUuid,
        ) -> rdc_server_application::PortFuture<'a, Option<rdc_server_domain::GrantIncarnation>>
        {
            Box::pin(async move {
                Ok(self.permits(principal, device).await?.then(|| {
                    GrantIncarnation::new(uuid::Uuid::from_u128(
                        self.generation.load(std::sync::atomic::Ordering::SeqCst) as u128,
                    ))
                }))
            })
        }
    }

    #[tokio::test]
    async fn revoked_silent_stream_cancels_only_its_pending_http_request()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_old_stream_cancelled(false).await
    }

    #[tokio::test]
    async fn replaced_grant_cancels_old_http_stream_without_touching_other_stream()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_old_stream_cancelled(true).await
    }

    async fn assert_old_stream_cancelled(replace: bool) -> Result<(), Box<dyn std::error::Error>> {
        use rdc_server_domain::route::{ConnectionUuid, DeviceBootUuid, ServerEpochUuid};
        let route = ConnectionLease {
            device_uuid: DeviceUuid::new(uuid::Uuid::from_u128(1))?,
            boot_uuid: DeviceBootUuid::new(uuid::Uuid::from_u128(2))?,
            connection_uuid: ConnectionUuid::new(uuid::Uuid::from_u128(3))?,
            server_epoch_uuid: ServerEpochUuid::new(uuid::Uuid::from_u128(4))?,
            generation: 1,
        };
        let data = Arc::new(DataChannelAdmissions::default());
        let access = Arc::new(SwitchableAccess {
            allowed: std::sync::atomic::AtomicBool::new(true),
            generation: std::sync::atomic::AtomicUsize::new(0),
            checked: tokio::sync::Notify::new(),
        });
        let stream = uuid::Uuid::new_v4();
        let other_stream = uuid::Uuid::new_v4();
        let request = |id| v1::RequestProxy {
            proxy_session_uuid: Some(wire_uuid(uuid::Uuid::new_v4())),
            stream_uuid: Some(wire_uuid(id)),
            method: "GET".into(),
            relative_path: "/events".into(),
            headers: Vec::new(),
            body: Vec::new(),
            end_of_body: true,
            stream_response: true,
        };
        let (_, _, events) = data.request_http(route, request(stream), Instant::now())?;
        let (_, _, other_events) =
            data.request_http(route, request(other_stream), Instant::now())?;
        let mut reader = StreamingHttp {
            events,
            data: data.clone(),
            access: access.clone(),
            caller: PrincipalRef::new("issuer".into(), "alice".into())?,
            incarnation: GrantIncarnation::LEGACY,
            route,
            stream,
            timeout: Duration::from_mins(1),
            permission_check: tokio::time::interval(Duration::from_millis(100)),
            finished: false,
        };
        let revoke = async {
            access.checked.notified().await;
            if replace {
                access
                    .generation
                    .store(1, std::sync::atomic::Ordering::SeqCst);
            } else {
                access
                    .allowed
                    .store(false, std::sync::atomic::Ordering::SeqCst);
            }
        };
        let (result, ()) = tokio::join!(
            tokio::time::timeout(Duration::from_secs(2), reader.head()),
            revoke,
        );
        assert!(matches!(result, Ok(Err(ProxyError::NotFound))));
        drop(reader);
        assert!(data.has_pending(route.device_uuid, Instant::now()));
        assert!(!other_events.is_closed());
        data.cancel_http(route, other_stream, Instant::now());
        assert!(!data.has_pending(route.device_uuid, Instant::now()));
        Ok(())
    }
}

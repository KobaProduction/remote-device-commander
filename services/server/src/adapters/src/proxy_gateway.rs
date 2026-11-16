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
use rdc_server_domain::{DeviceUuid, PrincipalRef, route::ProxySessionUuid};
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

    async fn verify_caller(
        &self,
        caller: &PrincipalRef,
        route: ConnectionLease,
    ) -> Result<(), ProxyError> {
        if self
            .access
            .permits(caller, route.device_uuid)
            .await
            .map_err(|_| ProxyError::Unavailable)?
        {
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
        self.verify_caller(caller, route).await?;
        let _opening = self.open_lock.lock().await;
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
        self.verify_caller(caller, route).await?;
        let stream = uuid::Uuid::new_v4();
        let request = request_frame(input, stream, false);
        let result = self.request_started(caller, route, request).await;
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
        self.verify_caller(caller, route).await?;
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
            route,
            stream,
            timeout: self.data.policy().http_stream_timeout,
            permission_check: tokio::time::interval(self.data.policy().file_progress_timeout),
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
            || async { self.verify_caller(caller, route).await },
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
        self.verify_caller(caller, route).await?;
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
            .permits(&self.caller, self.route.device_uuid)
            .await
            .map_err(|_| ProxyError::Unavailable)?
        {
            Ok(())
        } else {
            Err(ProxyError::NotFound)
        }
    }

    async fn head(&mut self) -> Result<(u16, Vec<(String, String)>), ProxyError> {
        self.permitted().await?;
        let first = tokio::time::timeout(self.timeout, self.events.recv())
            .await
            .map_err(|_| ProxyError::Unavailable)?
            .ok_or(ProxyError::Unavailable)?;
        self.permitted().await?;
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
        loop {
            let message = tokio::select! {
                _ = self.permission_check.tick() => {
                    if let Err(error) = self.permitted().await {
                        self.finished = true;
                        return Some(Err(error));
                    }
                    continue;
                }
                result = tokio::time::timeout(self.timeout, self.events.recv()) => result,
            };
            let Ok(Some(event)) = message else {
                self.finished = true;
                return Some(Err(ProxyError::Unavailable));
            };
            if let Err(error) = self.permitted().await {
                self.finished = true;
                return Some(Err(error));
            }
            match event.event {
                Some(v1::proxy_event::Event::Body(body)) => {
                    if self
                        .data
                        .grant_http_credit(
                            self.route,
                            self.stream,
                            u32::try_from(body.data.len()).ok()?,
                        )
                        .is_err()
                    {
                        self.finished = true;
                        return Some(Err(ProxyError::Unavailable));
                    }
                    return Some(Ok(body.data));
                }
                Some(v1::proxy_event::Event::Complete(_)) => {
                    self.finished = true;
                    return None;
                }
                _ => {
                    self.finished = true;
                    return Some(Err(ProxyError::Unavailable));
                }
            }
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
    loop {
        tokio::select! {
            _ = permission_check.tick() => authorized().await?,
            event = tokio::time::timeout(idle_timeout, frames.recv()) => {
                let event = event.map_err(|_| ProxyError::Unavailable)?
                    .ok_or(ProxyError::Unavailable)?;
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
}

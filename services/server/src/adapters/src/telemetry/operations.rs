//! Operational metrics at authenticated adapter boundaries; never record payloads.
use axum::{
    Router,
    extract::{MatchedPath, Request, State},
    http::{Method, StatusCode},
    middleware::{self, Next},
    response::Response,
};
use opentelemetry::{
    KeyValue,
    metrics::{Counter, Histogram},
};
use std::{future::Future, time::Instant};
use tracing::{Instrument, Span, field};

#[derive(Clone, Copy)]
pub(crate) enum Outcome {
    Ok,
    Denied,
    Rejected,
    Error,
    Cancelled,
}
impl Outcome {
    fn label(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Denied => "denied",
            Self::Rejected => "rejected",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
        }
    }

    fn from_status(status: StatusCode) -> Self {
        match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Self::Denied,
            status if status.is_server_error() => Self::Error,
            status if status.is_client_error() => Self::Rejected,
            _ => Self::Ok,
        }
    }
}

/// Instruments are registered once per adapter, not per request.
#[derive(Clone)]
pub(crate) struct OperationMetrics {
    requests: Counter<u64>,
    duration: Histogram<f64>,
}
impl OperationMetrics {
    pub(crate) fn from_global() -> Self {
        let meter = opentelemetry::global::meter("rdc-server");
        Self {
            requests: meter.u64_counter("rdc.requests").build(),
            duration: meter
                .f64_histogram("rdc.request.duration")
                .with_unit("ms")
                .build(),
        }
    }

    pub(crate) async fn observe<T>(
        &self,
        transport: &'static str,
        operation: &'static str,
        future: impl Future<Output = T>,
        classify: impl FnOnce(&T) -> Outcome,
    ) -> T {
        let mut observation = Observation {
            metrics: self,
            transport,
            operation,
            started: Instant::now(),
            span: tracing::info_span!(
                "rdc.operation",
                transport,
                operation,
                outcome = field::Empty,
                otel.status_code = field::Empty,
            ),
            finished: false,
        };
        let result = future.instrument(observation.span.clone()).await;
        observation.finish(classify(&result));
        result
    }
}

struct Observation<'a> {
    metrics: &'a OperationMetrics,
    transport: &'static str,
    operation: &'static str,
    started: Instant,
    span: Span,
    finished: bool,
}
impl Observation<'_> {
    fn finish(&mut self, outcome: Outcome) {
        self.finished = true;
        let label = outcome.label();
        let duration_ms = self.started.elapsed().as_secs_f64() * 1000.0;
        let attributes = [
            KeyValue::new("transport", self.transport),
            KeyValue::new("operation", self.operation),
            KeyValue::new("outcome", label),
        ];
        self.metrics.requests.add(1, &attributes);
        self.metrics.duration.record(duration_ms, &attributes);
        self.span.record("outcome", label);
        if matches!(outcome, Outcome::Error | Outcome::Cancelled) {
            self.span.record("otel.status_code", "ERROR");
        }
        self.span.in_scope(|| {
            tracing::debug!(outcome = label, duration_ms, "RDC operation completed");
        });
    }
}
impl Drop for Observation<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.finish(Outcome::Cancelled);
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ChannelKind {
    Control,
    Data,
}
impl ChannelKind {
    fn label(self) -> &'static str {
        match self {
            Self::Control => "control",
            Self::Data => "data",
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ChannelEnd {
    Shutdown,
    RouteClosed,
    PeerClosed,
    SocketError,
    AuthorizationLost,
    InvalidFrame,
    Unavailable,
    IdleOrUnavailable,
    RevalidationFailed,
    Cancelled,
}
impl ChannelEnd {
    fn label(self) -> &'static str {
        match self {
            Self::Shutdown => "shutdown",
            Self::RouteClosed => "route_closed",
            Self::PeerClosed => "peer_closed",
            Self::SocketError => "socket_error",
            Self::AuthorizationLost => "authorization_lost",
            Self::InvalidFrame => "invalid_frame",
            Self::Unavailable => "unavailable",
            Self::IdleOrUnavailable => "idle_or_unavailable",
            Self::RevalidationFailed => "revalidation_failed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Clone)]
pub(crate) struct ChannelMetrics {
    active: opentelemetry::metrics::UpDownCounter<i64>,
    events: Counter<u64>,
    duration: Histogram<f64>,
}
impl ChannelMetrics {
    pub(crate) fn from_global() -> Self {
        let meter = opentelemetry::global::meter("rdc-server");
        Self {
            active: meter.i64_up_down_counter("rdc.wss.active_channels").build(),
            events: meter.u64_counter("rdc.wss.channel.events").build(),
            duration: meter
                .f64_histogram("rdc.wss.channel.duration")
                .with_unit("ms")
                .build(),
        }
    }

    pub(crate) fn attached(&self, kind: ChannelKind) -> ChannelObservation<'_> {
        let channel = kind.label();
        self.active.add(1, &[KeyValue::new("channel", channel)]);
        self.events.add(
            1,
            &[
                KeyValue::new("channel", channel),
                KeyValue::new("event", "connected"),
                KeyValue::new("reason", "accepted"),
            ],
        );
        tracing::info!(channel, "RDC WSS channel attached");
        ChannelObservation {
            metrics: self,
            kind,
            started: Instant::now(),
            end: ChannelEnd::Cancelled,
        }
    }
}

pub(crate) struct ChannelObservation<'a> {
    metrics: &'a ChannelMetrics,
    kind: ChannelKind,
    started: Instant,
    end: ChannelEnd,
}
impl ChannelObservation<'_> {
    pub(crate) fn close(mut self, end: ChannelEnd) {
        self.end = end;
    }
}
impl Drop for ChannelObservation<'_> {
    fn drop(&mut self) {
        let channel = self.kind.label();
        let reason = self.end.label();
        self.metrics
            .active
            .add(-1, &[KeyValue::new("channel", channel)]);
        self.metrics.events.add(
            1,
            &[
                KeyValue::new("channel", channel),
                KeyValue::new("event", "disconnected"),
                KeyValue::new("reason", reason),
            ],
        );
        let duration_ms = self.started.elapsed().as_secs_f64() * 1000.0;
        self.metrics.duration.record(
            duration_ms,
            &[
                KeyValue::new("channel", channel),
                KeyValue::new("reason", reason),
            ],
        );
        tracing::info!(channel, reason, duration_ms, "RDC WSS channel detached");
    }
}

// Only matched, allowlisted templates may contribute operation dimensions.
// Neither raw URI, query, user-supplied method nor path segment is exported.
fn http_operation(method: &Method, matched: Option<&str>, is_mcp: bool) -> &'static str {
    match (method, matched) {
        (&Method::GET, Some("/api/v1/devices")) => "list_devices",
        (&Method::GET, Some("/api/v1/activity")) => "recent_activity",
        (&Method::DELETE, Some("/api/v1/devices")) => "unlink_all_devices",
        (&Method::GET, Some("/api/v1/devices/{device_uuid}")) => "get_device",
        (&Method::DELETE, Some("/api/v1/devices/{device_uuid}")) => "unlink_device",
        (&Method::GET, Some("/api/v1/devices/{device_uuid}/terminals")) => "list_terminals",
        (&Method::GET, Some("/api/v1/pairings/{pairing_uuid}")) => "get_pairing",
        (&Method::POST, Some("/api/v1/pairings/{pairing_uuid}/confirm")) => "confirm_pairing",
        (&Method::POST, Some("/api/v1/pairings/lookup")) => "lookup_pairing",
        (
            _,
            Some(
                "/devices/{device_uuid}/{port}/mcp"
                | "/devices/{device_uuid}/{port}/http"
                | "/devices/{device_uuid}/{port}/http/{*path}",
            ),
        ) => "gateway",
        (_, Some("/auth/login")) => "login",
        (_, Some("/auth/callback")) => "callback",
        (_, Some("/auth/me")) => "session",
        (_, Some("/auth/logout")) => "logout",
        _ if is_mcp => "mcp_transport",
        _ => "other",
    }
}

async fn observe_http(
    State(metrics): State<OperationMetrics>,
    request: Request,
    next: Next,
) -> Response {
    let operation = http_operation(
        request.method(),
        request
            .extensions()
            .get::<MatchedPath>()
            .map(MatchedPath::as_str),
        request.uri().path() == "/mcp",
    );
    metrics
        .observe("http", operation, next.run(request), |response| {
            Outcome::from_status(response.status())
        })
        .await
}

/// Wraps the complete HTTP surface, including failed authentication.
/// For streaming responses the duration measures response admission, not EOF.
#[must_use = "use the instrumented router"]
pub fn instrument_http(app: Router) -> Router {
    app.layer(middleware::from_fn_with_state(
        OperationMetrics::from_global(),
        observe_http,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metric_labels_are_fixed_for_routes_and_unknown_inputs() {
        assert_eq!(
            http_operation(
                &Method::DELETE,
                Some("/api/v1/devices/{device_uuid}"),
                false
            ),
            "unlink_device"
        );
        assert_eq!(
            http_operation(&Method::GET, Some("/secret/individual-identifier"), false),
            "other"
        );
        assert_eq!(http_operation(&Method::POST, None, true), "mcp_transport");
    }
}

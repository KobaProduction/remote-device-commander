//! Server-mediated observations of native client command handlers.
//! Client reports are advisory measurements, not authority or OS execution proof.
use opentelemetry::{
    KeyValue,
    metrics::{Counter, Histogram},
};
use rdc_protocol_wire::v1;
use tracing::Span;
use tracing_opentelemetry::OpenTelemetrySpanExt as _;

/// Reports beyond the command reply budget are not useful telemetry.
const MAX_HANDLER_US: u32 = 30_000_000;

pub(crate) struct ClientCommandMetrics {
    reports: Counter<u64>,
    duration: Histogram<f64>,
}

impl Default for ClientCommandMetrics {
    fn default() -> Self {
        let meter = opentelemetry::global::meter("rdc-server");
        Self {
            reports: meter.u64_counter("rdc.client.command.reports").build(),
            duration: meter
                .f64_histogram("rdc.client.command.handler.duration")
                .with_unit("ms")
                .build(),
        }
    }
}

pub(crate) fn trace_context() -> Option<v1::TraceContext> {
    let context = Span::current().context();
    let mut carrier = std::collections::HashMap::<String, String>::new();
    opentelemetry::global::get_text_map_propagator(|propagator| {
        propagator.inject_context(&context, &mut carrier);
    });
    let traceparent = carrier.remove("traceparent")?;
    // Only the SDK-generated v00 parent is carried. No baggage or
    // externally supplied tracestate is needed on the private channel.
    if traceparent.len() != 55 || !traceparent.starts_with("00-") {
        return None;
    }
    Some(v1::TraceContext {
        traceparent,
        tracestate: String::new(),
    })
}

pub(crate) fn operation_name(action: &v1::command::Action) -> &'static str {
    use v1::command::Action;
    match action {
        Action::StartTerminal(_) => "start_terminal",
        Action::ListTerminals(_) => "list_terminals",
        Action::WriteTerminal(_) => "write_terminal",
        Action::ReadTerminal(_) => "read_terminal",
        Action::ResizeTerminal(_) => "resize_terminal",
        Action::TerminateTerminal(_) => "terminate_terminal",
        Action::BeginUpload(_) => "begin_upload",
        Action::BeginDownload(_) => "begin_download",
        Action::WriteTransferChunk(_) => "write_transfer_chunk",
        Action::ReadTransferChunk(_) => "read_transfer_chunk",
        Action::CompleteUpload(_) => "complete_upload",
        Action::CancelTransfer(_) => "cancel_transfer",
        Action::GetTransfer(_) => "get_transfer",
        Action::ReadFile(_) => "read_file",
        Action::WriteFile(_) => "write_file",
        Action::CreateDirectory(_) => "create_directory",
        Action::ListDirectory(_) => "list_directory",
        Action::MoveFile(_) => "move_file",
        Action::GetFileInfo(_) => "get_file_info",
        Action::EditText(_) => "edit_text",
        Action::StartSearch(_) => "start_search",
        Action::ReadSearch(_) => "read_search",
        Action::StopSearch(_) => "stop_search",
        Action::ListSearches(_) => "list_searches",
        Action::OpenProxy(_) => "open_proxy",
        Action::RequestProxy(_) => "request_proxy",
        Action::CloseProxy(_) => "close_proxy",
        Action::ListProxies(_) => "list_proxies",
        Action::CancelProxyStream(_) => "cancel_proxy_stream",
        Action::WriteProxyBody(_) => "write_proxy_body",
    }
}

fn bounded_duration(value: Option<u64>) -> Option<u32> {
    u32::try_from(value?)
        .ok()
        .filter(|value| *value <= MAX_HANDLER_US)
}

fn outcome(result: &v1::CommandResult) -> &'static str {
    match v1::OperationState::try_from(result.state) {
        Ok(v1::OperationState::Completed) => "ok",
        Ok(v1::OperationState::Failed) => "error",
        Ok(v1::OperationState::Cancelled) => "cancelled",
        Ok(v1::OperationState::Indeterminate) => "indeterminate",
        _ => "invalid",
    }
}

impl ClientCommandMetrics {
    pub(crate) fn record(
        &self,
        operation: &'static str,
        result: &v1::CommandResult,
        expected: Option<&v1::TraceContext>,
        echoed: Option<&v1::TraceContext>,
    ) {
        let outcome = outcome(result);
        let span = Span::current();
        span.record("outcome", outcome);
        if outcome != "ok" {
            span.record("otel.status_code", "ERROR");
        }
        let Some(duration_us) = bounded_duration(result.handler_duration_us) else {
            // Old peers omit the report. Malformed diagnostic data must
            // not change the command result or close the connection.
            return;
        };
        let correlated = expected.is_some() && expected == echoed;
        let attributes = [
            KeyValue::new("operation", operation),
            KeyValue::new("outcome", outcome),
        ];
        self.reports.add(1, &attributes);
        self.duration
            .record(f64::from(duration_us) / 1000.0, &attributes);
        span.record("client_handler_duration_us", i64::from(duration_us));
        span.record("trace_context_echoed", correlated);
        tracing::debug!(
            operation,
            outcome,
            duration_us,
            trace_context_echoed = correlated,
            "RDC client handler report received"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_or_out_of_budget_reports_do_not_fabricate_measurements() {
        assert_eq!(bounded_duration(None), None);
        assert_eq!(bounded_duration(Some(0)), Some(0));
        assert_eq!(bounded_duration(Some(30_000_000)), Some(MAX_HANDLER_US));
        assert_eq!(bounded_duration(Some(30_000_001)), None);
        assert_eq!(bounded_duration(Some(u64::MAX)), None);
    }
}

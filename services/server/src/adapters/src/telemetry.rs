//! Bounded runtime telemetry with real OTLP traces, metrics and log records.
use opentelemetry::{
    KeyValue,
    metrics::{Counter, MeterProvider},
    trace::TracerProvider,
};
use opentelemetry_otlp::{Protocol, WithExportConfig, WithHttpConfig, WithTonicConfig};
use opentelemetry_sdk::{
    Resource,
    logs::{BatchConfigBuilder as LogBatchConfig, BatchLogProcessor, SdkLoggerProvider},
    metrics::{PeriodicReader, SdkMeterProvider},
    trace::{BatchConfigBuilder as TraceBatchConfig, BatchSpanProcessor, SdkTracerProvider},
};
use std::time::Duration;
use tracing_subscriber::{filter::filter_fn, prelude::*};

pub(crate) mod device;
mod operations;
pub use operations::instrument_http;
pub(crate) use operations::{ChannelEnd, ChannelKind, ChannelMetrics, OperationMetrics, Outcome};
/// Bounded exporter or SDK failure.
pub type TelemetryError = Box<dyn std::error::Error + Send + Sync>;

/// Supported standard OTLP transports.
#[derive(Debug, Clone, Copy)]
pub enum OtlpProtocol {
    /// OTLP/gRPC.
    Grpc,
    /// OTLP/HTTP binary Protobuf.
    HttpProtobuf,
    /// OTLP/HTTP JSON.
    HttpJson,
}
impl OtlpProtocol {
    /// Parses the standard protocol configuration.
    ///
    /// # Errors
    /// Rejects unsupported protocol names.
    pub fn parse(value: &str) -> Result<Self, TelemetryError> {
        match value {
            "grpc" => Ok(Self::Grpc),
            "http/protobuf" => Ok(Self::HttpProtobuf),
            "http/json" => Ok(Self::HttpJson),
            _ => Err("unsupported OTLP protocol".into()),
        }
    }
}

/// Runtime-owned bounded providers; no telemetry SDK enters inner layers.
pub struct Telemetry {
    traces: SdkTracerProvider,
    metrics: SdkMeterProvider,
    logs: SdkLoggerProvider,
    request_counter: Counter<u64>,
}
impl Telemetry {
    /// Configures all signals from standard OTEL settings.
    ///
    /// # Errors
    /// Returns invalid configuration or exporter initialization failures.
    pub fn from_environment() -> Result<Self, TelemetryError> {
        let trace_protocol = protocol_for("TRACES")?;
        let metric_protocol = protocol_for("METRICS")?;
        let log_protocol = protocol_for("LOGS")?;
        let bearer = match std::env::var("OTEL_BEARER_TOKEN") {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotPresent) => None,
            Err(std::env::VarError::NotUnicode(_)) => {
                return Err("invalid OTEL_BEARER_TOKEN".into());
            }
        };
        if bearer.as_deref().is_some_and(|value| !value.is_empty()) {
            reject_duplicate_authorization()?;
        }
        Self::build(
            None,
            [trace_protocol, metric_protocol, log_protocol],
            bearer.as_deref(),
        )
    }
    fn build(
        endpoint: Option<&str>,
        protocols: [OtlpProtocol; 3],
        bearer: Option<&str>,
    ) -> Result<Self, TelemetryError> {
        let authorization = bearer_header(bearer)?;
        let resource = Resource::builder()
            .with_service_name("rdc-server")
            .with_attributes([
                KeyValue::new("service.version", env!("CARGO_PKG_VERSION")),
                KeyValue::new("service.instance.id", uuid::Uuid::new_v4().to_string()),
            ])
            .build();
        let trace_config = TraceBatchConfig::default()
            .with_max_queue_size(512)
            .with_max_export_batch_size(128)
            .build();
        let traces = SdkTracerProvider::builder()
            .with_resource(resource.clone())
            .with_span_processor(
                BatchSpanProcessor::builder(span_exporter(
                    endpoint,
                    protocols[0],
                    authorization.as_deref(),
                )?)
                .with_batch_config(trace_config)
                .build(),
            )
            .with_max_attributes_per_span(16)
            .with_max_events_per_span(32)
            .build();
        let reader = PeriodicReader::builder(metric_exporter(
            endpoint,
            protocols[1],
            authorization.as_deref(),
        )?)
        .with_interval(Duration::from_secs(30))
        .build();
        let metrics = SdkMeterProvider::builder()
            .with_resource(resource.clone())
            .with_reader(reader)
            .build();
        let log_config = LogBatchConfig::default()
            .with_max_queue_size(512)
            .with_max_export_batch_size(128)
            .build();
        let logs = SdkLoggerProvider::builder()
            .with_resource(resource)
            .with_log_processor(
                BatchLogProcessor::builder(log_exporter(
                    endpoint,
                    protocols[2],
                    authorization.as_deref(),
                )?)
                .with_batch_config(log_config)
                .build(),
            )
            .build();
        let request_counter = metrics
            .meter("rdc-server")
            .u64_counter("rdc.requests")
            .build();
        Ok(Self {
            traces,
            metrics,
            logs,
            request_counter,
        })
    }
    /// Creates a structured subscriber exporting product events only.
    #[must_use]
    pub fn dispatch(&self) -> tracing::Dispatch {
        let trace_layer = tracing_opentelemetry::layer()
            .with_tracer(self.traces.tracer("rdc-server"))
            .with_filter(filter_fn(|metadata| {
                metadata.target().starts_with("rdc_server")
            }));
        let log_layer =
            opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge::new(&self.logs)
                .with_filter(filter_fn(|metadata| {
                    metadata.target().starts_with("rdc_server")
                }));
        tracing::Dispatch::new(
            tracing_subscriber::registry()
                .with(trace_layer)
                .with(log_layer),
        )
    }
    /// Installs the runtime subscriber and W3C propagation.
    ///
    /// # Errors
    /// Fails if a global subscriber is already installed.
    pub fn install(&self) -> Result<(), TelemetryError> {
        tracing::dispatcher::set_global_default(self.dispatch())?;
        opentelemetry::global::set_tracer_provider(self.traces.clone());
        opentelemetry::global::set_meter_provider(self.metrics.clone());
        opentelemetry::global::set_text_map_propagator(
            opentelemetry_sdk::propagation::TraceContextPropagator::new(),
        );
        Ok(())
    }
    /// Records a bounded operation/outcome dimension, never a user/device UUID.
    pub fn record_request(&self, operation: &'static str, outcome: &'static str) {
        self.request_counter.add(
            1,
            &[
                KeyValue::new("operation", operation),
                KeyValue::new("outcome", outcome),
            ],
        );
    }
    /// Flushes every signal with a bounded deadline, even if one fails.
    ///
    /// # Errors
    /// Returns a signal shutdown failure after attempting all three.
    pub fn shutdown(self) -> Result<(), TelemetryError> {
        let results = [
            self.traces.shutdown_with_timeout(Duration::from_secs(3)),
            self.logs.shutdown_with_timeout(Duration::from_secs(3)),
            self.metrics.shutdown_with_timeout(Duration::from_secs(3)),
        ];
        for result in results {
            result?;
        }
        Ok(())
    }
}
fn protocol_for(signal: &str) -> Result<OtlpProtocol, TelemetryError> {
    let value = std::env::var(format!("OTEL_EXPORTER_OTLP_{signal}_PROTOCOL"))
        .or_else(|_| std::env::var("OTEL_EXPORTER_OTLP_PROTOCOL"))
        .unwrap_or_else(|_| "http/protobuf".into());
    OtlpProtocol::parse(&value)
}
fn http_protocol(protocol: OtlpProtocol) -> Protocol {
    match protocol {
        OtlpProtocol::HttpJson => Protocol::HttpJson,
        _ => Protocol::HttpBinary,
    }
}
// Construct credentials at the exporter boundary; never log a token or a header value.
fn bearer_header(bearer: Option<&str>) -> Result<Option<String>, TelemetryError> {
    let Some(token) = bearer.filter(|token| !token.is_empty()) else {
        return Ok(None);
    };
    let unpadded = token.trim_end_matches('=');
    // RFC 6750 b64token. Reject unresolved Shared references and control characters.
    if token.len() > 8192
        || unpadded.is_empty()
        || !unpadded
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-._~+/".contains(&byte))
    {
        return Err("invalid OTEL_BEARER_TOKEN".into());
    }
    Ok(Some(format!("Bearer {token}")))
}

fn reject_duplicate_authorization() -> Result<(), TelemetryError> {
    // The SDK's native environment headers override builder headers. Never allow
    // an unrelated Authorization value to silently replace the shared credential.
    for variable in [
        "OTEL_EXPORTER_OTLP_HEADERS",
        "OTEL_EXPORTER_OTLP_TRACES_HEADERS",
        "OTEL_EXPORTER_OTLP_METRICS_HEADERS",
        "OTEL_EXPORTER_OTLP_LOGS_HEADERS",
    ] {
        match std::env::var(variable) {
            Ok(headers) if has_authorization(&headers) => {
                return Err("conflicting OTLP authorization configuration".into());
            }
            Err(std::env::VarError::NotUnicode(_)) => {
                return Err("invalid OTLP header configuration".into());
            }
            _ => {}
        }
    }
    Ok(())
}

fn has_authorization(headers: &str) -> bool {
    headers
        .split(',')
        .filter_map(|header| header.split_once('='))
        .any(|(name, _)| name.trim().eq_ignore_ascii_case("authorization"))
}

fn authorize_http<B: WithHttpConfig>(builder: B, authorization: Option<&str>) -> B {
    match authorization {
        Some(value) => builder.with_headers(std::collections::HashMap::from([(
            "authorization".to_owned(),
            value.to_owned(),
        )])),
        None => builder,
    }
}

fn authorize_grpc<B: WithTonicConfig>(
    builder: B,
    authorization: Option<&str>,
) -> Result<B, TelemetryError> {
    let Some(value) = authorization else {
        return Ok(builder);
    };
    let mut value: tonic::metadata::MetadataValue<tonic::metadata::Ascii> = value
        .parse()
        .map_err(|_| "invalid OTLP authorization metadata")?;
    value.set_sensitive(true);
    let mut metadata = tonic::metadata::MetadataMap::new();
    metadata.insert("authorization", value);
    Ok(builder.with_metadata(metadata))
}

fn span_exporter(
    endpoint: Option<&str>,
    protocol: OtlpProtocol,
    authorization: Option<&str>,
) -> Result<opentelemetry_otlp::SpanExporter, TelemetryError> {
    if matches!(protocol, OtlpProtocol::Grpc) {
        let builder = opentelemetry_otlp::SpanExporter::builder()
            .with_tonic()
            .with_timeout(Duration::from_secs(2));
        return Ok(authorize_grpc(builder, authorization)?.build()?);
    }
    let builder = authorize_http(
        opentelemetry_otlp::SpanExporter::builder()
            .with_http()
            .with_protocol(http_protocol(protocol))
            .with_timeout(Duration::from_secs(2)),
        authorization,
    );
    Ok(if let Some(endpoint) = endpoint {
        builder
            .with_endpoint(format!("{endpoint}/v1/traces"))
            .build()?
    } else {
        builder.build()?
    })
}
fn metric_exporter(
    endpoint: Option<&str>,
    protocol: OtlpProtocol,
    authorization: Option<&str>,
) -> Result<opentelemetry_otlp::MetricExporter, TelemetryError> {
    if matches!(protocol, OtlpProtocol::Grpc) {
        let builder = opentelemetry_otlp::MetricExporter::builder()
            .with_tonic()
            .with_timeout(Duration::from_secs(2));
        return Ok(authorize_grpc(builder, authorization)?.build()?);
    }
    let builder = authorize_http(
        opentelemetry_otlp::MetricExporter::builder()
            .with_http()
            .with_protocol(http_protocol(protocol))
            .with_timeout(Duration::from_secs(2)),
        authorization,
    );
    Ok(if let Some(endpoint) = endpoint {
        builder
            .with_endpoint(format!("{endpoint}/v1/metrics"))
            .build()?
    } else {
        builder.build()?
    })
}
fn log_exporter(
    endpoint: Option<&str>,
    protocol: OtlpProtocol,
    authorization: Option<&str>,
) -> Result<opentelemetry_otlp::LogExporter, TelemetryError> {
    if matches!(protocol, OtlpProtocol::Grpc) {
        let builder = opentelemetry_otlp::LogExporter::builder()
            .with_tonic()
            .with_timeout(Duration::from_secs(2));
        return Ok(authorize_grpc(builder, authorization)?.build()?);
    }
    let builder = authorize_http(
        opentelemetry_otlp::LogExporter::builder()
            .with_http()
            .with_protocol(http_protocol(protocol))
            .with_timeout(Duration::from_secs(2)),
        authorization,
    );
    Ok(if let Some(endpoint) = endpoint {
        builder
            .with_endpoint(format!("{endpoint}/v1/logs"))
            .build()?
    } else {
        builder.build()?
    })
}

/// Emits a safe probe through the runtime's real three-signal configuration.
///
/// # Errors
/// Returns exporter or shutdown failures.
pub fn export_probe(endpoint: &str) -> Result<(), TelemetryError> {
    let telemetry = Telemetry::build(Some(endpoint), [OtlpProtocol::HttpJson; 3], None)?;
    emit_probe(telemetry)
}

fn emit_probe(telemetry: Telemetry) -> Result<(), TelemetryError> {
    tracing::dispatcher::with_default(&telemetry.dispatch(), || {
        let span = tracing::info_span!("rdc.request", operation = "inventory");
        let _entered = span.enter();
        telemetry.record_request("inventory", "ok");
        tracing::info!(target:"rdc_server::telemetry",outcome="ok","request completed");
    });
    telemetry.shutdown()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        body::Bytes,
        extract::{OriginalUri, State},
        http::{HeaderMap, StatusCode, header},
        response::{IntoResponse, Response},
        routing::post,
    };
    use std::{
        collections::BTreeSet,
        sync::{Arc, Mutex},
    };

    // Synthetic credential, not an actual deployment secret.
    const TOKEN: &str = "rdc-fixture-token";

    type Signals = Arc<Mutex<BTreeSet<(String, String)>>>;

    async fn receive(
        State(signals): State<Signals>,
        OriginalUri(uri): OriginalUri,
        headers: HeaderMap,
        body: Bytes,
    ) -> Response {
        if headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            != Some("Bearer rdc-fixture-token")
        {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        if body.is_empty()
            || body
                .windows(TOKEN.len())
                .any(|part| part == TOKEN.as_bytes())
        {
            return StatusCode::BAD_REQUEST.into_response();
        }
        let content_type = match headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
        {
            Some("application/json") => "application/json",
            Some("application/x-protobuf") => "application/x-protobuf",
            _ => return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response(),
        };
        if let Ok(mut signals) = signals.lock() {
            signals.insert((uri.path().to_owned(), content_type.to_owned()));
        }
        let response = if content_type == "application/json" {
            "{}"
        } else {
            ""
        };
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, content_type)],
            response,
        )
            .into_response()
    }

    #[tokio::test]
    async fn all_http_signals_use_the_bearer_credential_without_exporting_it_in_payloads()
    -> Result<(), TelemetryError> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = format!("http://{}", listener.local_addr()?);
        let signals = Signals::default();
        let router = Router::new()
            .route("/v1/{signal}", post(receive))
            .with_state(signals.clone());
        let server = tokio::spawn(async move { axum::serve(listener, router).await });
        let result = tokio::task::spawn_blocking(move || {
            for protocol in [OtlpProtocol::HttpJson, OtlpProtocol::HttpProtobuf] {
                emit_probe(Telemetry::build(
                    Some(&endpoint),
                    [protocol; 3],
                    Some(TOKEN),
                )?)?;
            }
            Ok::<(), TelemetryError>(())
        })
        .await?;
        server.abort();
        result?;
        let signals = signals.lock().map_err(|_| "receiver poisoned")?;
        for signal in ["traces", "metrics", "logs"] {
            for content_type in ["application/json", "application/x-protobuf"] {
                assert!(
                    signals.contains(&(format!("/v1/{signal}"), content_type.to_owned())),
                    "missing authenticated {signal} export with {content_type}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn bearer_configuration_rejects_unresolved_references_and_invalid_headers()
    -> Result<(), TelemetryError> {
        assert!(bearer_header(None)?.is_none());
        assert!(bearer_header(Some(""))?.is_none());
        assert_eq!(
            bearer_header(Some("fixture+/_~.-=="))?.as_deref(),
            Some("Bearer fixture+/_~.-==")
        );
        for invalid in [
            "{{team.OTEL_BEARER_TOKEN}}",
            "Bearer fixture",
            "abc=def",
            "abc\r\nheader",
            "=",
        ] {
            let result = bearer_header(Some(invalid));
            assert!(result.is_err_and(|error| error.to_string() == "invalid OTEL_BEARER_TOKEN"));
        }
        assert!(has_authorization("x-header=test, Authorization=ignored"));
        assert!(!has_authorization("x-header=authorization"));
        Ok(())
    }
}

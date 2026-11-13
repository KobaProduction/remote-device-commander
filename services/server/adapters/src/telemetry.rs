//! Bounded runtime telemetry with real OTLP traces, metrics and log records.
use opentelemetry::{
    KeyValue,
    metrics::{Counter, MeterProvider},
    trace::TracerProvider,
};
use opentelemetry_otlp::{Protocol, WithExportConfig};
use opentelemetry_sdk::{
    Resource,
    logs::{BatchConfigBuilder as LogBatchConfig, BatchLogProcessor, SdkLoggerProvider},
    metrics::{PeriodicReader, SdkMeterProvider},
    trace::{BatchConfigBuilder as TraceBatchConfig, BatchSpanProcessor, SdkTracerProvider},
};
use std::time::Duration;
use tracing_subscriber::{filter::filter_fn, prelude::*};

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
        Self::build(None, [trace_protocol, metric_protocol, log_protocol])
    }
    fn build(endpoint: Option<&str>, protocols: [OtlpProtocol; 3]) -> Result<Self, TelemetryError> {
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
                BatchSpanProcessor::builder(span_exporter(endpoint, protocols[0])?)
                    .with_batch_config(trace_config)
                    .build(),
            )
            .with_max_attributes_per_span(16)
            .with_max_events_per_span(32)
            .build();
        let reader = PeriodicReader::builder(metric_exporter(endpoint, protocols[1])?)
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
                BatchLogProcessor::builder(log_exporter(endpoint, protocols[2])?)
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
fn span_exporter(
    endpoint: Option<&str>,
    protocol: OtlpProtocol,
) -> Result<opentelemetry_otlp::SpanExporter, TelemetryError> {
    if matches!(protocol, OtlpProtocol::Grpc) {
        return Ok(opentelemetry_otlp::SpanExporter::builder()
            .with_tonic()
            .with_timeout(Duration::from_secs(2))
            .build()?);
    }
    let builder = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_protocol(http_protocol(protocol))
        .with_timeout(Duration::from_secs(2));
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
) -> Result<opentelemetry_otlp::MetricExporter, TelemetryError> {
    if matches!(protocol, OtlpProtocol::Grpc) {
        return Ok(opentelemetry_otlp::MetricExporter::builder()
            .with_tonic()
            .with_timeout(Duration::from_secs(2))
            .build()?);
    }
    let builder = opentelemetry_otlp::MetricExporter::builder()
        .with_http()
        .with_protocol(http_protocol(protocol))
        .with_timeout(Duration::from_secs(2));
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
) -> Result<opentelemetry_otlp::LogExporter, TelemetryError> {
    if matches!(protocol, OtlpProtocol::Grpc) {
        return Ok(opentelemetry_otlp::LogExporter::builder()
            .with_tonic()
            .with_timeout(Duration::from_secs(2))
            .build()?);
    }
    let builder = opentelemetry_otlp::LogExporter::builder()
        .with_http()
        .with_protocol(http_protocol(protocol))
        .with_timeout(Duration::from_secs(2));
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
    let telemetry = Telemetry::build(Some(endpoint), [OtlpProtocol::HttpJson; 3])?;
    tracing::dispatcher::with_default(&telemetry.dispatch(), || {
        let span = tracing::info_span!("rdc.request", operation = "inventory");
        let _entered = span.enter();
        telemetry.record_request("inventory", "ok");
        tracing::info!(target:"rdc_server::telemetry",outcome="ok","request completed");
    });
    telemetry.shutdown()
}

//! Real local OTLP/HTTP receiver evidence for traces, metrics, logs and redaction.
use axum::{
    Json, Router,
    extract::{OriginalUri, State},
    routing::post,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
type Received = Arc<Mutex<BTreeMap<String, Value>>>;
async fn receive(
    State(received): State<Received>,
    OriginalUri(uri): OriginalUri,
    Json(body): Json<Value>,
) -> Json<Value> {
    if let Ok(mut messages) = received.lock() {
        messages.insert(uri.path().to_owned(), body);
    }
    Json(serde_json::json!({}))
}
#[tokio::test]
async fn actual_otlp_receiver_observes_all_signals_and_trace_log_correlation()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let received = Received::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}", listener.local_addr()?);
    let router = Router::new()
        .route("/v1/{signal}", post(receive))
        .with_state(received.clone());
    let server = tokio::spawn(async move { axum::serve(listener, router).await });
    tokio::task::spawn_blocking(move || rdc_server_adapters::telemetry::export_probe(&endpoint))
        .await??;
    server.abort();
    let messages = received.lock().map_err(|_| "receiver poisoned")?;
    for signal in ["traces", "metrics", "logs"] {
        assert!(
            messages.contains_key(&format!("/v1/{signal}")),
            "missing real {signal} export"
        );
    }
    let spans = &messages["/v1/traces"]["resourceSpans"][0]["scopeSpans"][0]["spans"];
    let logs = &messages["/v1/logs"]["resourceLogs"][0]["scopeLogs"][0]["logRecords"];
    assert_eq!(spans[0]["traceId"], logs[0]["traceId"]);
    assert!(
        spans[0]["traceId"]
            .as_str()
            .is_some_and(|trace| !trace.is_empty())
    );
    let exported = serde_json::to_string(&*messages)?;
    assert!(!exported.contains("Authorization"));
    assert!(!exported.contains("Bearer"));
    assert!(!exported.contains("password"));
    Ok(())
}

//! Actual Axum routing, authorization, serialization and `OpenAPI` contracts.
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use rdc_server_adapters::{
    http::{HttpState, ServiceCredential, export_openapi, router},
    memory::MemoryStore,
};
use rdc_server_application::{
    Capabilities, ConnectionProjection, Inventory, OperatingSystem, RegisteredDevice,
};
use rdc_server_domain::{
    AccessGrant, DeviceRegistration, DeviceUuid, KeyFingerprint, PrincipalRef,
};
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;
const TOKEN: &str = "test-only-service-credential-000000000000";

fn app() -> Result<axum::Router, Box<dyn std::error::Error>> {
    let store = Arc::new(MemoryStore::default());
    let principal = PrincipalRef::new("test-issuer".into(), "alice".into())?;
    for (n, visible) in [(1, true), (2, false)] {
        let device_uuid = DeviceUuid::new(Uuid::from_u128(n))?;
        let key = KeyFingerprint::new([1; 32]);
        let mut registration =
            DeviceRegistration::pending(device_uuid, format!("private-{n}"), key)?;
        registration.approve(key)?;
        let grantee = if visible {
            principal.clone()
        } else {
            PrincipalRef::new("test-issuer".into(), "bob".into())?
        };
        store
            .insert(
                RegisteredDevice {
                    registration,
                    os: OperatingSystem::Linux,
                    architecture: "aarch64".into(),
                },
                AccessGrant::new(grantee, device_uuid),
                ConnectionProjection {
                    online: true,
                    last_seen_unix_ms: Some(0),
                    generation: Some(u64::MAX),
                    capabilities: Capabilities {
                        terminal: true,
                        files: true,
                        http_proxy: false,
                    },
                },
            )
            .map_err(|e| format!("{e:?}"))?;
    }
    let inventory = Arc::new(Inventory::new(store.clone(), store.clone(), store));
    Ok(router(HttpState::new(
        inventory,
        Some(ServiceCredential::new(TOKEN.into(), principal)?),
    ))
    .0)
}
async fn request(
    path: &str,
    authenticate: bool,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().uri(path);
    if authenticate {
        builder = builder.header("authorization", format!("Bearer {TOKEN}"));
    }
    let response = app()?.oneshot(builder.body(Body::empty())?).await?;
    let status = response.status();
    let body = response.into_body().collect().await?.to_bytes();
    Ok((status, serde_json::from_slice(&body)?))
}
#[tokio::test]
async fn inventory_is_filtered_lossless_and_present_nullable()
-> Result<(), Box<dyn std::error::Error>> {
    let (status, body) = request("/api/v1/devices", true).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["total"], "1");
    assert_eq!(
        body["items"][0]["connection_generation"],
        u64::MAX.to_string()
    );
    assert!(body.get("next_cursor").is_some_and(Value::is_null));
    let (status, detail) =
        request("/api/v1/devices/00000000-0000-0000-0000-000000000001", true).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["device_uuid"], body["items"][0]["device_uuid"]);
    Ok(())
}
#[tokio::test]
async fn denials_and_invalid_input_have_nonleaking_error_envelopes()
-> Result<(), Box<dyn std::error::Error>> {
    let (status, body) = request("/api/v1/devices", false).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "UNAUTHENTICATED");
    for path in [
        "/api/v1/devices?limit=0",
        "/api/v1/devices?limit=101",
        "/api/v1/devices?limit=abc",
        "/api/v1/devices?cursor=bad",
        "/api/v1/devices/not-a-uuid",
    ] {
        let (status, body) = request(path, true).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(body["code"], "INVALID_ARGUMENT");
    }
    for n in [2, 3] {
        let (status, body) =
            request(&format!("/api/v1/devices/{}", Uuid::from_u128(n)), true).await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["code"], "NOT_FOUND");
        assert_eq!(body["message"], "Resource not found");
        assert!(!body.to_string().contains("private"));
    }
    Ok(())
}
#[test]
fn openapi_is_deterministic_and_comes_from_real_routes() -> Result<(), Box<dyn std::error::Error>> {
    let exported = export_openapi()?;
    assert_eq!(exported, export_openapi()?);
    let api: Value = serde_json::from_str(&exported)?;
    assert_eq!(api["openapi"], "3.1.0");
    assert_eq!(
        api["paths"]["/api/v1/devices"]["get"]["operationId"],
        "listDevices"
    );
    assert_eq!(
        api["paths"]["/api/v1/devices/{device_uuid}"]["get"]["operationId"],
        "getDevice"
    );
    let required = api["components"]["schemas"]["DeviceSummary"]["required"]
        .as_array()
        .ok_or("missing required fields")?;
    assert!(required.contains(&Value::from("last_seen_at")));
    assert!(required.contains(&Value::from("connection_generation")));
    assert!(!exported.contains(TOKEN));
    Ok(())
}

#[test]
fn review_query_parameters_are_optional_and_product_metadata_is_owned()
-> Result<(), Box<dyn std::error::Error>> {
    let api: Value = serde_json::from_str(&export_openapi()?)?;
    let parameters = api["paths"]["/api/v1/devices"]["get"]["parameters"]
        .as_array()
        .ok_or("missing query parameters")?;
    assert_eq!(parameters.len(), 2);
    for parameter in parameters {
        assert_eq!(parameter["in"], "query");
        assert_eq!(parameter["required"], false);
    }
    assert!(api["info"].get("contact").is_none());
    assert!(api["info"].get("description").is_none());
    Ok(())
}
#[tokio::test]
async fn review_malformed_path_preserves_auth_order_and_json_errors()
-> Result<(), Box<dyn std::error::Error>> {
    for (authenticated, expected) in [
        (false, StatusCode::UNAUTHORIZED),
        (true, StatusCode::BAD_REQUEST),
    ] {
        let mut builder = Request::builder().uri("/api/v1/devices/%FF");
        if authenticated {
            builder = builder.header("authorization", format!("Bearer {TOKEN}"));
        }
        let response = app()?.oneshot(builder.body(Body::empty())?).await?;
        assert_eq!(response.status(), expected);
        assert_eq!(
            response
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some("application/json")
        );
        let body: Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert!(body["request_id"].is_string());
    }
    Ok(())
}

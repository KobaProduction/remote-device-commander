//! Actual product regression over the operator-approved owned local TLS fixture.
//! This explicit profile never succeeds by skipping absent fixture inputs.
#![cfg(feature = "owned-server-integration")]

use std::{env, path::PathBuf, process::Command};

#[test]
fn approved_identity_uses_verified_tls13_for_grpc_and_wss() -> Result<(), Box<dyn std::error::Error>>
{
    let fixture = PathBuf::from(env::var("RDC_OWNED_TLS_FIXTURE_DIR")?).canonicalize()?;
    let data = PathBuf::from(env::var("RDC_OWNED_DATA_ROOT")?).canonicalize()?;
    let device = env::var("RDC_OWNED_DEVICE_UUID")?;
    assert!(
        !data.starts_with(&fixture),
        "Fixture data must not expose credential files"
    );
    for (kind, address) in [
        ("grpc", "https://localhost:9031"),
        ("wss", "wss://localhost:9032/device/v1/connect"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_remote-device-commander"))
            .args([
                "--server",
                address,
                "--transport",
                kind,
                "--device-uuid",
                &device,
            ])
            .arg("--ca-cert")
            .arg(fixture.join("ca.pem"))
            .arg("--client-cert")
            .arg(fixture.join("approved-device.pem"))
            .arg("--client-key")
            .arg(fixture.join("device.key"))
            .arg("--file-root")
            .arg(&data)
            .arg("--once")
            .output()?;
        assert!(
            output.status.success(),
            "{kind} actual connection failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout)
                .contains("connected heartbeat=ok http_proxy=off")
        );
    }
    Ok(())
}

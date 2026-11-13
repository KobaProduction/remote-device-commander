//! Local operator administration, distinct from external provider provisioning.
use rdc_server_adapters::{
    enrollment::{inspect_csr, issue_device_certificate},
    live_routes::LiveRoutes,
    persistence::SeaRegistry,
};
use rdc_server_application::{
    OperatingSystem,
    registry::{Administrator, Enrollment, RegistryCommands},
};
use rdc_server_domain::{DeviceUuid, PrincipalRef, route::ServerEpochUuid};
use std::{io::Write, path::Path, sync::Arc};
type Error = Box<dyn std::error::Error>;

pub fn database_url() -> Result<String, Error> {
    if let Ok(url) = std::env::var("RDC_DATABASE_URL") {
        Ok(url)
    } else {
        std::fs::create_dir_all("rdc-data")?;
        Ok("sqlite://rdc-data/registry.db?mode=rwc".into())
    }
}
fn device(value: &str) -> Result<DeviceUuid, Error> {
    Ok(DeviceUuid::new(value.parse()?)?)
}
fn actor() -> Result<Administrator, Error> {
    Ok(Administrator::verified(PrincipalRef::new(
        "urn:rdc:local-operator".into(),
        std::env::var("RDC_OPERATOR_SUBJECT").unwrap_or_else(|_| "local-cli".into()),
    )?))
}
async fn commands() -> Result<(Arc<SeaRegistry>, RegistryCommands), Error> {
    let store = Arc::new(
        SeaRegistry::connect(&database_url()?)
            .await
            .map_err(|e| format!("registry unavailable: {e:?}"))?,
    );
    let epoch = ServerEpochUuid::new("00000000-0000-0000-0000-000000000001".parse()?)?;
    let commands = RegistryCommands::new(store.clone(), Arc::new(LiveRoutes::new(epoch)));
    Ok((store, commands))
}
pub async fn enroll(
    device_uuid: &str,
    label: String,
    os: &str,
    architecture: String,
    csr: &Path,
) -> Result<(), Error> {
    let input = std::fs::read(csr)?;
    let verified = inspect_csr(&input)?;
    let (_, commands) = commands().await?;
    let os = match os {
        "windows" => OperatingSystem::Windows,
        "linux" => OperatingSystem::Linux,
        "unknown" => OperatingSystem::Unknown,
        _ => return Err("unsupported platform value".into()),
    };
    commands
        .enroll(Enrollment {
            device_uuid: device(device_uuid)?,
            label,
            os,
            architecture,
            key: verified.key,
            csr_sha256: verified.csr_sha256,
        })
        .await
        .map_err(|e| format!("enrollment rejected: {e:?}"))?;
    println!("pending enrollment {device_uuid}");
    Ok(())
}
pub async fn approve(
    device_uuid: &str,
    csr: &Path,
    ca_cert: &Path,
    ca_key: &Path,
    output: &Path,
) -> Result<(), Error> {
    let input = std::fs::read(csr)?;
    let verified = inspect_csr(&input)?;
    let device_uuid = device(device_uuid)?;
    let certificate = issue_device_certificate(
        &input,
        device_uuid,
        &std::fs::read_to_string(ca_cert)?,
        &std::fs::read_to_string(ca_key)?,
    )?;
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(output)?;
    let (_, commands) = commands().await?;
    commands
        .approve(&actor()?, device_uuid, verified.csr_sha256, verified.key)
        .await
        .map_err(|e| format!("approval rejected: {e:?}"))?;
    file.write_all(certificate.as_bytes())
        .map_err(|_| "approval committed but certificate output failed")?;
    file.sync_all()?;
    println!("approved enrollment {}", device_uuid.value());
    Ok(())
}
pub async fn grant(
    device_uuid: &str,
    issuer: String,
    subject: String,
    revoke: bool,
) -> Result<(), Error> {
    let (_, commands) = commands().await?;
    commands
        .grant(
            &actor()?,
            &PrincipalRef::new(issuer, subject)?,
            device(device_uuid)?,
            !revoke,
        )
        .await
        .map_err(|e| format!("access change rejected: {e:?}"))?;
    println!("device access changed");
    Ok(())
}
pub async fn revoke(device_uuid: &str) -> Result<(), Error> {
    let (_, commands) = commands().await?;
    commands
        .revoke(&actor()?, device(device_uuid)?)
        .await
        .map_err(|e| format!("revocation rejected: {e:?}"))?;
    println!("device revoked");
    Ok(())
}

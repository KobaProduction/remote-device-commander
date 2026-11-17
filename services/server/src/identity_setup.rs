//! Explicit, one-time operator provisioning of RDC's public OIDC client.
//! There is deliberately no provider management credential in normal server startup.
use std::{
    error::Error,
    path::{Path, PathBuf},
};

use rdc_server_adapters::{
    identity_registration::{RegistrationSpec, ZitadelRegistrar, install_public_config},
    oidc::OidcConfig,
};

fn read_credential(path: &Path) -> Result<String, Box<dyn Error>> {
    let info = std::fs::symlink_metadata(path)?;
    if !info.file_type().is_file() {
        return Err("administrative credential must be a regular file".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if info.permissions().mode() & 0o077 != 0 {
            return Err("administrative credential must not be accessible to other users".into());
        }
    }
    if info.len() > 8_194 {
        return Err("administrative credential file exceeds maximum length".into());
    }
    let value = std::fs::read_to_string(path)?;
    let token = value.trim_end_matches(['\r', '\n']);
    if token.is_empty() || token.len() > 8_192 || token.chars().any(char::is_whitespace) {
        return Err("invalid administrative credential file".into());
    }
    Ok(token.to_owned())
}

/// Register or adopt one matching public OIDC application in an existing project.
/// This is never called during `serve` and never creates an `IdP` project or user.
///
/// # Errors
/// Unsafe credentials, missing permissions, registration drift and file failures fail closed.
pub async fn ensure_client(
    issuer: &str,
    origin: &str,
    project_id: &str,
    admin_token_file: &Path,
    output: Option<PathBuf>,
) -> Result<(), Box<dyn Error>> {
    let spec = RegistrationSpec::new(issuer, origin, project_id)?;
    let path = match output {
        Some(path) => path,
        None => OidcConfig::configured_path()?
            .0
            .ok_or("identity config file needs an explicit --output for a non-SQLite deployment")?,
    };
    let existing = match std::fs::symlink_metadata(&path) {
        Ok(_) => {
            let config = OidcConfig::from_file(&path)?;
            if config.issuer() != issuer || config.origin() != origin {
                return Err(
                    "configured identity authority does not match the requested registration"
                        .into(),
                );
            }
            Some(config)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let admin_token = read_credential(admin_token_file)?;
    let config = ZitadelRegistrar::new()?
        .ensure_client(
            &spec,
            &admin_token,
            existing.as_ref().map(OidcConfig::client_id),
        )
        .await?;
    let created = install_public_config(&path, &config)?;
    if created {
        println!(
            "RDC public identity configuration installed: {}",
            path.display()
        );
    } else {
        println!(
            "RDC public identity configuration already matches: {}",
            path.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operator_token_must_be_a_restricted_regular_file() -> Result<(), Box<dyn Error>> {
        let temp = std::env::temp_dir().join(format!("rdc-identity-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&temp)?;
        let token_file = temp.join("administrator.token");
        std::fs::write(&token_file, b"example-test-only-token\n")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&token_file, std::fs::Permissions::from_mode(0o644))?;
            assert!(read_credential(&token_file).is_err());
            std::fs::set_permissions(&token_file, std::fs::Permissions::from_mode(0o600))?;
        }
        assert_eq!(read_credential(&token_file)?, "example-test-only-token");
        std::fs::write(&token_file, b"invalid token with spaces")?;
        assert!(read_credential(&token_file).is_err());
        std::fs::remove_file(&token_file)?;
        std::fs::remove_dir(&temp)?;
        Ok(())
    }
}

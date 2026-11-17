//! Typed runtime commands and composition.
use clap::{Parser, Subcommand};
use rdc_server_adapters::http::export_openapi;
use std::{net::SocketAddr, path::PathBuf};

#[derive(Parser)]
#[command(version, about = "Remote Device Commander control server")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Export deterministic `OpenAPI` without external dependencies.
    ExportOpenapi {
        /// Destination; stdout when omitted.
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Print a locally derived API credential (operator terminal only).
    /// Never use the encryption root itself as an HTTP token.
    LocalApiToken,
    /// Once-only OIDC application registration in an existing ZITADEL project.
    /// The provider admin credential is read from a restricted file only here.
    RegisterIdentity {
        /// Existing OIDC issuer (HTTPS).
        #[arg(long)]
        issuer: String,
        /// Approved RDC public HTTPS origin, with no trailing slash.
        #[arg(long)]
        origin: String,
        /// Explicit existing ZITADEL project to use; never create a new project.
        #[arg(long)]
        project_id: String,
        /// One-time provider administrative credential file; never persisted by RDC.
        #[arg(long)]
        admin_token_file: PathBuf,
        /// Override output file; normally derived from the existing `SQLite` database URL.
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Serve management and configured authenticated device listeners.
    Serve {
        /// Management bind address.
        #[arg(long, default_value = "127.0.0.1:9030")]
        bind: SocketAddr,
        /// Explicit non-persistent inventory checkpoint.
        #[arg(long)]
        ephemeral: bool,
    },
    /// Record a verified signed CSR as pending.
    Enroll {
        #[arg(long)]
        device_uuid: String,
        #[arg(long)]
        csr: PathBuf,
        #[arg(long)]
        label: String,
        #[arg(long, default_value = "unknown")]
        os: String,
        #[arg(long, default_value = "unknown")]
        architecture: String,
    },
    /// Approve the enrolled P-256 public key without issuing a TLS certificate.
    Approve {
        #[arg(long)]
        device_uuid: String,
        #[arg(long)]
        csr: PathBuf,
    },
    /// Grant or revoke ordinary per-device access for an issuer-scoped subject.
    GrantAccess {
        #[arg(long)]
        device_uuid: String,
        #[arg(long)]
        issuer: String,
        #[arg(long)]
        subject: String,
        #[arg(long)]
        revoke: bool,
    },
    /// Commit device revocation; active channels revalidate within five seconds.
    RevokeDevice {
        #[arg(long)]
        device_uuid: String,
    },
}
pub async fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::ExportOpenapi { output } => {
            let schema = export_openapi()?;
            if let Some(output) = output {
                if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(output, schema)?;
            } else {
                print!("{schema}");
            }
            Ok(())
        }
        Command::RegisterIdentity {
            issuer,
            origin,
            project_id,
            admin_token_file,
            output,
        } => {
            crate::identity_setup::ensure_client(
                &issuer,
                &origin,
                &project_id,
                &admin_token_file,
                output,
            )
            .await
        }
        Command::LocalApiToken => {
            let token = rdc_server_adapters::persistence::local_api_token()
                .map_err(|_| "RDC_ENCRYPTION_KEY must be 64 hex characters")?;
            println!("{token}");
            Ok(())
        }
        Command::Serve { bind, ephemeral } => crate::runtime::serve(bind, ephemeral).await,
        Command::Enroll {
            device_uuid,
            csr,
            label,
            os,
            architecture,
        } => crate::administration::enroll(&device_uuid, label, &os, architecture, &csr).await,
        Command::Approve { device_uuid, csr } => {
            crate::administration::approve(&device_uuid, &csr).await
        }
        Command::GrantAccess {
            device_uuid,
            issuer,
            subject,
            revoke,
        } => crate::administration::grant(&device_uuid, issuer, subject, revoke).await,
        Command::RevokeDevice { device_uuid } => crate::administration::revoke(&device_uuid).await,
    }
}

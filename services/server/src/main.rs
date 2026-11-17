//! Remote Device Commander server composition-root bootstrap.

use std::process::ExitCode;

mod administration;
mod cli;
mod identity_setup;
mod runtime;

#[tokio::main]
async fn main() -> ExitCode {
    match cli::run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rdc-server: {error}");
            ExitCode::FAILURE
        }
    }
}

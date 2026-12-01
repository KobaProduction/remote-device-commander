//! Remote Device Commander client composition-root bootstrap.

use std::process::ExitCode;
mod device_run;

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.as_slice() == ["--version"] {
        println!("rdc-client {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if args.as_slice() == ["--help"] {
        println!(
            "rdc-client [--portable | --data-dir PATH] [--config FILE] [--ca-cert TEST_CA] [--once] [--enable-http-proxy]\nrdc-client --server wss://host/device/v1/connect --transport wss --device-uuid UUID --client-key PKCS8_PATH --file-root PATH [--ca-cert TEST_CA] [--once]\nrdc-client --version | --self-check\nConfigured mode uses device.env, device.key and files/ in the selected profile directory. --portable selects rdc-data beside the executable. --config selects an externally provisioned device.env. Explicit identity flags cannot be mixed with profile selection. First-run browser pairing is not yet available; provision an approved device identity first. HTTP proxy is off unless explicitly enabled at launch."
        );
        return ExitCode::SUCCESS;
    }
    let result = if args.as_slice() == ["--self-check"] {
        tokio::task::spawn_blocking(rdc_client_adapters::self_check::run)
            .await
            .unwrap_or(Err(rdc_client_domain::Error::Internal))
    } else {
        device_run::run(&args).await
    };
    match result {
        Ok(()) => {
            if args.as_slice() == ["--self-check"] {
                println!("terminal=ok binary=ok http_proxy=off");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("rdc-client failed: {error:?}");
            ExitCode::FAILURE
        }
    }
}

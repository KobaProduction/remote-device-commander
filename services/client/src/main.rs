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
            "rdc-client --version | --self-check\nrdc-client --server wss://host/device/v1/connect --transport wss --device-uuid UUID --client-key PKCS8_PATH --file-root PATH [--ca-cert TEST_CA] [--once]\nWSS uses Coolify HTTPS and a registered P-256 device key. --client-cert is only for legacy gRPC; HTTP proxy is off by default."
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

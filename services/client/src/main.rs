//! Remote Device Commander client composition-root bootstrap.

use std::process::ExitCode;
mod device_run;

#[cfg(target_os = "linux")]
fn service(action: &str) -> ExitCode {
    use std::os::unix::process::CommandExt;
    use std::process::Command;
    let mut command = if std::path::Path::new("/etc/init.d/remote-device-commander").is_file() {
        let mut manager = Command::new("rc-service");
        manager.args(["remote-device-commander", action]);
        manager
    } else {
        let mut manager = Command::new("systemctl");
        manager.args([action, "remote-device-commander.service"]);
        manager
    };
    let error = command.exec();
    eprintln!("Cannot {action} the remote-device-commander service: {error}");
    ExitCode::FAILURE
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(target_os = "linux")]
    if let [action] = args.as_slice()
        && matches!(action.as_str(), "start" | "stop" | "status")
    {
        return service(action);
    }
    if args.as_slice() == ["--version"] {
        println!(
            "remote-device-commander {}",
            option_env!("RDC_BUILD_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))
        );
        return ExitCode::SUCCESS;
    }
    if args.as_slice() == ["--help"] || args.as_slice() == ["-h"] {
        #[cfg(target_os = "linux")]
        println!("Installed service: remote-device-commander start | stop | status");
        #[cfg(all(target_os = "linux", feature = "wss"))]
        println!(
            "Register service profile as root: remote-device-commander register [--server HTTPS_ORIGIN]"
        );
        println!(
            "Remote Device Commander\n\nUSAGE:\n  remote-device-commander [--portable | --data-dir PATH] [--server HTTPS_ORIGIN]\n  remote-device-commander --info | --version | --self-check\n  remote-device-commander [--portable | --data-dir PATH] --status | --logout | --resume\n\nFirst run: remote-device-commander --portable (interactive), or add --server https://your-rdc-server for automation.\nThe executable prepares its own UUID, P-256 key and public enrollment request.\nOpen the displayed private link, sign in if needed, and confirm the device.\nThe client automatically connects after approval. Later runs reuse the same identity in one device.json.\nThe terminal starts in the launch directory.\n\nOPTIONS:\n  --server HTTPS_ORIGIN  Select the RDC server on first run (or exact control WSS URL).\n  --portable             Store the profile in remote-device-commander-data beside the executable.\n  --temporary            Fresh portable profile; one connection, retired on disconnect.\n  --data-dir PATH        Select an explicit profile directory.\n  --config FILE          Select device.json in the profile directory.\n  --file-root PATH       Existing transfer directory; default is the launch directory.\n  --pair                 Restore a previously removed account link using browser confirmation.\n  --init                 Prepare/validate local identity only, without connecting.\n  --status               Inspect local profile and runtime lock; never connect.\n  --unregister           Permanently revoke this device on the server. Requires --config.\n  --logout               Disable local connections; stop the client/service first. Keeps identity and files.\n  --resume               Allow local connections again; start the client/service explicitly.\n  --once                 Do not reconnect after a failed or closed connection.\n  --enable-http-proxy    Explicitly enable device-local loopback HTTP proxy. Default: off.\n  --verbose              Show bounded local command text and terminal results. Default: counters only.\n  --info                 Print native system and build information as JSON.\n  --self-check           Check local terminal and binary-file adapters.\n  --version              Print the client version.\n  --help, -h             Show this help.\n\nOperator-provisioned identities: --server WSS_URL --transport wss --device-uuid UUID --client-key PKCS8_PATH --file-root PATH. Do not mix with profile selectors.\n--ca-cert TEST_CA is available for explicitly trusted test environments.\nInstallation/PATH/services belong to external packages; this executable never installs or elevates itself."
        );
        return ExitCode::SUCCESS;
    }
    if args.as_slice() == ["--info"] {
        return match remote_device_commander_adapters::system_info::json() {
            Ok(info) => {
                println!("{info}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("remote-device-commander system information failed: {error:?}");
                ExitCode::FAILURE
            }
        };
    }
    let result = if args.as_slice() == ["--self-check"] {
        tokio::task::spawn_blocking(remote_device_commander_adapters::self_check::run)
            .await
            .unwrap_or(Err(remote_device_commander_domain::Error::Internal))
    } else {
        device_run::run(&args).await
    };
    match result {
        #[cfg(all(target_os = "linux", feature = "wss"))]
        Ok(()) if args.first().is_some_and(|command| command == "register") => service("start"),
        Ok(()) => {
            if args.as_slice() == ["--self-check"] {
                println!("terminal=ok binary=ok http_proxy=off");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("remote-device-commander failed: {error:?}");
            ExitCode::FAILURE
        }
    }
}

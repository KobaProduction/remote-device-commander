//! The client exposes a real isolated local acceptance path.
use std::process::Command;
#[test]
fn isolated_self_check_runs_a_real_terminal_and_binary_transfer()
-> Result<(), Box<dyn std::error::Error>> {
    let output = Command::new(
        option_env!("CARGO_BIN_EXE_rdc-client")
            .ok_or("client executable unavailable in Cargo test context")?,
    )
    .arg("--self-check")
    .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("terminal=ok binary=ok http_proxy=off")
    );
    Ok(())
}
#[test]
fn absent_configuration_and_unknown_options_fail_closed() -> Result<(), Box<dyn std::error::Error>>
{
    for arguments in [
        Vec::<&str>::new(),
        vec!["--disable-tls-verification"],
        vec!["--enable-http-proxy"],
    ] {
        let output = Command::new(
            option_env!("CARGO_BIN_EXE_rdc-client")
                .ok_or("client executable unavailable in Cargo test context")?,
        )
        .args(arguments)
        .output()?;
        assert!(!output.status.success());
    }
    Ok(())
}

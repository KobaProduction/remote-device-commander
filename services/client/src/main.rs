//! Remote Device Commander client composition-root bootstrap.

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() == 1 && args[0] == "--version" {
        println!("rdc-client {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    eprintln!(
        "rdc-client: architecture foundation only; runtime is not implemented. Use --version."
    );
    ExitCode::FAILURE
}

//! Runs the repository dependency policy against Cargo's full all-feature graph.

use std::path::Path;
use std::process::{Command, ExitCode};

fn metadata() -> Result<String, String> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if let [flag, path] = arguments.as_slice()
        && flag == "--metadata"
    {
        return std::fs::read_to_string(path).map_err(|error| error.to_string());
    }
    if !arguments.is_empty() {
        return Err("usage: rdc-architecture-check [--metadata <fixture.json>]".to_owned());
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .ok_or_else(|| "cannot locate workspace root".to_owned())?;
    let output = Command::new("cargo")
        .current_dir(root)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--all-features",
            "--locked",
        ])
        .output()
        .map_err(|error| format!("cargo metadata: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    String::from_utf8(output.stdout).map_err(|error| error.to_string())
}

fn client_tree() -> Result<String, String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .ok_or_else(|| "cannot locate workspace root".to_owned())?;
    let output = Command::new("cargo")
        .current_dir(root)
        .args([
            "tree",
            "--locked",
            "-p",
            "rdc-client",
            "--edges",
            "normal,build",
            "--prefix",
            "none",
            "--format",
            "{p}",
        ])
        .output()
        .map_err(|error| format!("cargo client tree: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    String::from_utf8(output.stdout).map_err(|error| error.to_string())
}

fn main() -> ExitCode {
    let fixture_mode = std::env::args().nth(1).is_some();
    let result = metadata().and_then(|input| {
        let check = if fixture_mode {
            rdc_architecture_check::check_metadata_json(&input)
        } else {
            let tree = client_tree()?;
            rdc_architecture_check::check_metadata_json_with_client_tree(&input, &tree)
        };
        check.map_err(|error| error.to_string())
    });
    match result {
        Ok(count) => {
            println!(
                "Architecture policy passed for {count} first-party crates (workspace graph + isolated client tree)."
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Architecture policy failed: {error}");
            ExitCode::FAILURE
        }
    }
}

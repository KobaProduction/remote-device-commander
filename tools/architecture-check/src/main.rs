//! Run the repository architecture policy on independent service Cargo workspaces.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

fn repository_root() -> Result<PathBuf, String> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .map(Path::to_path_buf)
        .ok_or_else(|| "cannot locate repository root".to_owned())
}

fn cargo_output(root: &Path, manifest: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("cargo")
        .current_dir(manifest.parent().unwrap_or(root))
        .arg(args[0])
        .args(&args[1..])
        .arg("--manifest-path")
        .arg(manifest)
        .output()
        .map_err(|error| format!("cargo {}: {error}", args[0]))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    String::from_utf8(output.stdout).map_err(|error| error.to_string())
}

fn check() -> Result<usize, String> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if let [flag, path] = arguments.as_slice()
        && flag == "--metadata"
    {
        let fixture = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
        return rdc_architecture_check::check_metadata_json(&fixture)
            .map_err(|error| error.to_string());
    }
    if !arguments.is_empty() {
        return Err("usage: rdc-architecture-check [--metadata <fixture.json>]".to_owned());
    }
    let root = repository_root()?;
    let server_manifest = root.join("services/server/Cargo.toml");
    let client_manifest = root.join("services/client/Cargo.toml");
    let server_graph = cargo_output(
        &root,
        &server_manifest,
        &[
            "metadata",
            "--format-version",
            "1",
            "--all-features",
            "--locked",
        ],
    )?;
    let client_graph = cargo_output(
        &root,
        &client_manifest,
        &[
            "metadata",
            "--format-version",
            "1",
            "--all-features",
            "--locked",
        ],
    )?;
    let client_tree = cargo_output(
        &root,
        &client_manifest,
        &[
            "tree",
            "--locked",
            "-p",
            "remote-device-commander",
            "--edges",
            "normal,build",
            "--prefix",
            "none",
            "--format",
            "{p}",
        ],
    )?;
    let server_count =
        rdc_architecture_check::check_metadata_json_with_client_tree(&server_graph, &client_tree)
            .map_err(|error| error.to_string())?;
    let client_count = rdc_architecture_check::check_metadata_json(&client_graph)
        .map_err(|error| error.to_string())?;
    // One shared protocol package appears in both service dependency graphs.
    Ok(server_count + client_count - 1)
}

fn main() -> ExitCode {
    match check() {
        Ok(count) => {
            println!(
                "Architecture policy passed for {count} first-party crates (independent server/client graphs + client tree)."
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Architecture policy failed: {error}");
            ExitCode::FAILURE
        }
    }
}

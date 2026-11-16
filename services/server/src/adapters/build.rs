//! Generate only service bindings against the authoritative shared wire DTOs.
use std::{error::Error, path::PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    let root = PathBuf::from("../../../../shared/protocol/proto");
    let schema = root.join("rdc/device/v1/device.proto");
    println!("cargo:rerun-if-changed={}", schema.display());
    let mut prost = tonic_prost_build::Config::new();
    prost.protoc_executable(protoc_bin_vendored::protoc_bin_path()?);
    tonic_prost_build::configure()
        .build_client(false)
        .build_server(true)
        .extern_path(".rdc.device.v1", "::rdc_protocol_wire::v1")
        .compile_with_config(prost, &[schema], &[root])?;
    Ok(())
}

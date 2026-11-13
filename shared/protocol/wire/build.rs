//! Deterministic generation from the single authoritative device schema.

use std::{env, error::Error, path::PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    let proto_root = PathBuf::from("../proto");
    let schema = proto_root.join("rdc/device/v1/device.proto");
    let output = PathBuf::from(env::var("OUT_DIR")?);
    let protoc = protoc_bin_vendored::protoc_bin_path()?;
    println!("cargo:rerun-if-changed={}", schema.display());
    let mut config = prost_build::Config::new();
    config
        .protoc_executable(protoc)
        .file_descriptor_set_path(output.join("rdc.device.v1.bin"))
        .skip_source_info()
        .boxed(".rdc.device.v1.Envelope.payload.client_hello")
        .boxed(".rdc.device.v1.Envelope.payload.command")
        .boxed(".rdc.device.v1.Envelope.payload.command_result")
        .boxed(".rdc.device.v1.Command")
        .compile_protos(&[schema], &[proto_root])?;
    Ok(())
}

//! Generate only the client service binding around the shared Prost messages.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=../../../../shared/protocol/proto/rdc/device/v1/device.proto");
    if std::env::var_os("CARGO_FEATURE_GRPC").is_some() {
        let mut config = tonic_prost_build::Config::new();
        config.protoc_executable(protoc_bin_vendored::protoc_bin_path()?);
        tonic_prost_build::configure()
            .build_server(false)
            .build_transport(false)
            .extern_path(".rdc.device.v1", "::rdc_protocol_wire::v1")
            .compile_with_config(
                config,
                &["../../../../shared/protocol/proto/rdc/device/v1/device.proto"],
                &["../../../../shared/protocol/proto"],
            )?;
    }
    Ok(())
}

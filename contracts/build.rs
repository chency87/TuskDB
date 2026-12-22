use std::{env, error::Error, fs, path::PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=proto");
    println!("cargo:rerun-if-changed=vendor");
    let mut compiler = protox::Compiler::new(["proto", "vendor"])?;
    compiler
        .include_imports(true)
        .open_files(["tuskdb/v1/commit.proto", "tuskdb/v1/query.proto"])?;

    // Encoding directly retains google.api.http extensions for transcoders.
    let descriptors = compiler.encode_file_descriptor_set();
    let out = PathBuf::from(env::var("OUT_DIR")?);
    fs::write(out.join("tuskdb.bin"), &descriptors)?;

    tonic_prost_build::configure()
        .build_transport(false)
        .compile_well_known_types(true)
        .extern_path(".google.protobuf", "::pbjson_types")
        .compile_fds(compiler.file_descriptor_set())?;

    pbjson_build::Builder::new()
        .register_descriptors(&descriptors)?
        .extern_path(".google.protobuf", "::pbjson_types")
        .preserve_proto_field_names()
        .build(&[".tuskdb.v1"])?;
    Ok(())
}

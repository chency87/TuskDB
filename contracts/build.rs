use std::{env, error::Error, fs, path::PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=proto");
    println!("cargo:rerun-if-changed=vendor");
    let mut compiler = protox::Compiler::new(["proto", "vendor"])?;
    let mut files = fs::read_dir("proto/tuskdb/v1")?
        .map(|entry| entry.map(|file| file.path()))
        .collect::<Result<Vec<_>, _>>()?;
    files.retain(|path| path.extension().is_some_and(|ext| ext == "proto"));
    files.sort();
    compiler.include_imports(true).open_files(files)?;

    // Encoding directly retains google.api.http extensions for transcoders.
    let descriptors = compiler.encode_file_descriptor_set();
    let out = PathBuf::from(env::var("OUT_DIR")?);
    fs::write(out.join("tuskdb.bin"), &descriptors)?;

    // Private RPCs use the same public value types but stay out of the HTTP descriptor set.
    compiler.open_file("tuskdb/internal/v1/services.proto")?;
    tonic_prost_build::configure()
        .build_transport(false)
        .compile_well_known_types(true)
        .extern_path(".google.protobuf", "::pbjson_types")
        // These answers carry a new API key. The crate formats them without it.
        .skip_debug([
            "tuskdb.v1.ManageTenantResponse",
            "tuskdb.v1.ChangeCatalogResponse",
        ])
        .compile_fds(compiler.file_descriptor_set())?;

    // Clients ignore fields and enum values they do not know, and the server refuses
    // an unknown update case with unsupported_update: an unknown oneof key leaves it empty.
    pbjson_build::Builder::new()
        .register_descriptors(&descriptors)?
        .extern_path(".google.protobuf", "::pbjson_types")
        .preserve_proto_field_names()
        .ignore_unknown_fields()
        .ignore_unknown_enum_variants()
        .build(&[".tuskdb.v1"])?;
    Ok(())
}

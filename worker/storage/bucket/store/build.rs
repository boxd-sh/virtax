fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=../proto");
    let files = protox::compile(["google/storage/v2/storage.proto"], ["../proto/googleapis"])?;
    // The messages are the bucket crate's: the stand-in serves what the
    // client sends, in the same types.
    tonic_prost_build::configure()
        .build_client(false)
        .generate_default_stubs(true)
        .extern_path(".google.api", "::virtax_bucket::google::api")
        .extern_path(".google.iam.v1", "::virtax_bucket::google::iam::v1")
        .extern_path(".google.rpc", "::virtax_bucket::google::rpc")
        .extern_path(".google.type", "::virtax_bucket::google::r#type")
        .extern_path(".google.storage.v2", "::virtax_bucket::google::storage::v2")
        .compile_fds(files)?;
    Ok(())
}

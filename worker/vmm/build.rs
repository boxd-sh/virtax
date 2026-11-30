fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=proto");
    println!("cargo::rerun-if-changed=../../cluster/proto");
    let files = protox::compile(["virtax/vmm/vmm.proto"], ["proto", "../../cluster/proto"])?;
    tonic_prost_build::configure()
        .generate_default_stubs(true)
        .extern_path(".virtax.cluster", "::virtax_cluster::proto")
        .compile_fds(files)?;
    Ok(())
}

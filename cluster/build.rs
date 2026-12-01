fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=proto");
    println!("cargo::rerun-if-changed=../machine/proto");
    let files = protox::compile(
        [
            "virtax/cluster/cluster.proto",
            "virtax/cluster/ingress.proto",
            "virtax/cluster/services.proto",
            "virtax/cluster/access.proto",
            "virtax/cluster/storage.proto",
            "virtax/cluster/replica.proto",
            "virtax/cluster/nodes.proto",
        ],
        ["proto", "../machine/proto"],
    )?;
    tonic_prost_build::configure()
        .generate_default_stubs(true)
        .extern_path(".virtax.machine", "::virtax_machine::proto")
        .compile_fds(files)?;
    Ok(())
}

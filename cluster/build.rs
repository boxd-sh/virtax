fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=proto");
    let files = protox::compile(
        [
            "virtax/cluster/cluster.proto",
            "virtax/cluster/machine.proto",
            "virtax/cluster/replica.proto",
            "virtax/cluster/nodes.proto",
        ],
        ["proto"],
    )?;
    tonic_prost_build::configure()
        .generate_default_stubs(true)
        .compile_fds(files)?;
    Ok(())
}

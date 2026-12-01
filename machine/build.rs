fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=proto");
    let files = protox::compile(
        ["virtax/machine/machine.proto", "virtax/machine/model.proto"],
        ["proto"],
    )?;
    tonic_prost_build::configure()
        .boxed(".virtax.machine.Start.from.oci")
        .compile_fds(files)?;
    Ok(())
}

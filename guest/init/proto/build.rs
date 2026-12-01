fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=virtax");
    let files = protox::compile(
        [
            "virtax/init/root.proto",
            "virtax/init/init.proto",
            "virtax/init/guest.proto",
            "virtax/files/files.proto",
        ],
        ["."],
    )?;
    tonic_prost_build::configure()
        .generate_default_stubs(true)
        .compile_fds(files)?;
    Ok(())
}

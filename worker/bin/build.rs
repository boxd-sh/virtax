fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=proto");
    println!("cargo::rerun-if-changed=../vmm/proto");
    println!("cargo::rerun-if-changed=../../machine/proto");
    let files = protox::compile(
        ["virtax/worker/workers.proto", "virtax/worker/reach.proto"],
        ["proto", "../vmm/proto", "../../machine/proto"],
    )?;
    methods(&files)?;
    tonic_prost_build::configure()
        .generate_default_stubs(true)
        .extern_path(".virtax.vmm", "::virtax_vmm::proto")
        .extern_path(".virtax.machine", "::virtax_machine::proto")
        .compile_fds(files)?;
    Ok(())
}

fn methods(files: &protox::prost_reflect::prost_types::FileDescriptorSet) -> std::io::Result<()> {
    let mut table = String::from("&[\n");
    for file in files
        .file
        .iter()
        .filter(|file| file.package().starts_with("virtax.worker"))
    {
        for service in &file.service {
            table.push_str(&format!(
                "    (\"{}.{}\", &[",
                file.package(),
                service.name()
            ));
            for method in &service.method {
                table.push_str(&format!("\"{}\", ", method.name()));
            }
            table.push_str("]),\n");
        }
    }
    table.push(']');
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    std::fs::write(out.join("methods.rs"), table)
}

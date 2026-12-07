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
        .bytes(".virtax.worker.PageChunk.data")
        .bytes(".virtax.worker.LastChunk.data")
        .bytes(".virtax.worker.AssetsChunk.data")
        .extern_path(".virtax.vmm", "::virtax_vmm::proto")
        .extern_path(".virtax.machine", "::virtax_machine::proto")
        .compile_fds(files)?;
    init_before()?;
    Ok(())
}

/// The messages of init's proto as release/before has it (tests/init-before), for the tests' stand-in of the init
/// of the build before, and the methods its services know.
fn init_before() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=tests/init-before");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR")?).join("init_before");
    std::fs::create_dir_all(&out)?;
    let files = protox::compile(
        [
            "virtax/init/init.proto",
            "virtax/init/root.proto",
            "virtax/init/guest.proto",
        ],
        ["tests/init-before"],
    )?;
    let mut known = String::from("&[\n");
    for file in &files.file {
        for service in &file.service {
            for method in &service.method {
                known.push_str(&format!(
                    "    \"/{}.{}/{}\",\n",
                    file.package(),
                    service.name(),
                    method.name()
                ));
            }
        }
    }
    known.push(']');
    std::fs::write(out.join("methods.rs"), known)?;
    tonic_prost_build::configure()
        .build_server(false)
        .build_client(false)
        .out_dir(&out)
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

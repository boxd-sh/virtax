fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut roots = vec!["proto"];
    if !std::path::Path::new("proto/virtax/machine").is_dir() {
        roots.push("../../machine/proto");
    }
    if !std::path::Path::new("proto/virtax/cluster").is_dir() {
        roots.push("../../cluster/proto");
    }
    for root in &roots {
        println!("cargo::rerun-if-changed={root}");
    }
    let files = protox::compile(
        [
            "virtax/control/cluster.proto",
            "virtax/control/network.proto",
            "virtax/control/disk.proto",
            "virtax/control/machine.proto",
            "virtax/control/point.proto",
            "virtax/control/range.proto",
            "virtax/control/port.proto",
            "virtax/control/gateway.proto",
            "virtax/control/host.proto",
            "virtax/control/zone.proto",
            "virtax/control/issuer.proto",
            "virtax/control/certificate.proto",
            "virtax/control/secret.proto",
            "virtax/control/registry.proto",
            "virtax/control/access.proto",
            "virtax/control/host_service.proto",
            "virtax/control/guest_service.proto",
            "virtax/control/inside.proto",
            "virtax/control/fs.proto",
        ],
        &roots,
    )?;
    methods(&files)?;
    tonic_prost_build::configure()
        .generate_default_stubs(true)
        .type_attribute(
            ".virtax.control.cluster.NodeAnswer.node",
            "#[allow(clippy::large_enum_variant)]",
        )
        .extern_path(".virtax.machine", "::virtax_machine::proto")
        .extern_path(".virtax.cluster", "::virtax_cluster_proto")
        .compile_fds(files)?;
    Ok(())
}

fn methods(files: &protox::prost_reflect::prost_types::FileDescriptorSet) -> std::io::Result<()> {
    let mut table = String::from("&[\n");
    for file in &files.file {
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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=proto");
    println!("cargo::rerun-if-changed=../../machine/proto");
    println!("cargo::rerun-if-changed=../../cluster/proto");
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
            "virtax/control/access.proto",
            "virtax/control/host_service.proto",
            "virtax/control/guest_service.proto",
            "virtax/control/inside.proto",
            "virtax/control/fs.proto",
        ],
        ["proto", "../../machine/proto", "../../cluster/proto"],
    )?;
    tonic_prost_build::configure()
        .generate_default_stubs(true)
        .extern_path(".virtax.machine", "::virtax_machine::proto")
        .extern_path(".virtax.cluster", "::virtax_cluster::proto")
        .compile_fds(files)?;
    Ok(())
}

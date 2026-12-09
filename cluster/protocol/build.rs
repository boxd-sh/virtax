fn main() -> Result<(), Box<dyn std::error::Error>> {
    let roots: &[&str] = if std::path::Path::new("proto").is_dir() {
        &["proto"]
    } else {
        &["../proto", "../../machine/proto"]
    };
    for root in roots {
        println!("cargo::rerun-if-changed={root}");
    }
    let files = protox::compile(
        [
            "virtax/cluster/cluster.proto",
            "virtax/cluster/ingress.proto",
            "virtax/cluster/services.proto",
            "virtax/cluster/hosted.proto",
            "virtax/cluster/access.proto",
            "virtax/cluster/storage.proto",
            "virtax/cluster/replica.proto",
            "virtax/cluster/nodes.proto",
            "virtax/cluster/changes.proto",
        ],
        roots,
    )?;
    methods(&files)?;
    state_fields(&files)?;
    tonic_prost_build::configure()
        .field_attribute(
            "virtax.cluster.State.segments",
            "#[deprecated(note = \"the pool's places are read through virtax_cluster::state::State::segments and written only by apply::pool\")]",
        )
        .generate_default_stubs(true)
        .extern_path(".virtax.machine", "::virtax_machine::proto")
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

/// The numbers of `State`'s fields that prost encodes before its segments
/// (it encodes fields in the order of their numbers), in that order, and the
/// number of the segments' own field.
fn state_fields(
    files: &protox::prost_reflect::prost_types::FileDescriptorSet,
) -> std::io::Result<()> {
    let state = files
        .file
        .iter()
        .filter(|file| file.package() == "virtax.cluster")
        .flat_map(|file| &file.message_type)
        .find(|message| message.name() == "State")
        .ok_or_else(|| std::io::Error::other("no message virtax.cluster.State"))?;
    let segments = state
        .field
        .iter()
        .find(|field| field.name() == "segments")
        .ok_or_else(|| std::io::Error::other("virtax.cluster.State has no segments"))?
        .number();
    let mut numbers: Vec<i32> = state
        .field
        .iter()
        .map(|field| field.number())
        .filter(|number| *number < segments)
        .collect();
    numbers.sort_unstable();
    let before: Vec<String> = numbers.iter().map(i32::to_string).collect();
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    std::fs::write(
        out.join("state_fields.rs"),
        format!(
            "/// The numbers of `State`'s fields encoded before its segments, in order.\npub const STATE_BEFORE_SEGMENTS: &[u32] = &[{}];\n/// The number of `State`'s segments.\npub const STATE_SEGMENTS: u32 = {};\n",
            before.join(", "),
            segments
        ),
    )
}

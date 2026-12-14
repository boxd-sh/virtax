use std::path::Path;

mod build_id {
    include!("build_id.rs");
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("the cluster crate is in the repository")?;
    for path in build_id::SOURCES.iter().chain(build_id::SCRIPTS) {
        println!("cargo::rerun-if-changed=../{path}");
    }
    let id = build_id::build_id(root, build_id::SOURCES, build_id::SCRIPTS)
        .map_err(|uncounted| uncounted.to_string())?;
    println!("cargo::rustc-env=VIRTAX_CLUSTER_BUILD={id}");
    Ok(())
}

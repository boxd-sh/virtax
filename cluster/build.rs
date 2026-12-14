use std::path::Path;

mod build_id {
    include!("build_id.rs");
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("the cluster crate is in the repository")?;
    for path in build_id::SOURCES.iter().chain(build_id::NAMED) {
        println!("cargo::rerun-if-changed=../{path}");
    }
    let (id, not_by_git) = build_id::build_id(root, build_id::SOURCES, build_id::NAMED)
        .map_err(|uncounted| uncounted.to_string())?;
    if let Some(why) = not_by_git {
        println!(
            "cargo::warning=the cluster's build id counts the sources on disk, as git could not name those checked in ({why}): a file not checked in changes it"
        );
    }
    println!("cargo::rustc-env=VIRTAX_CLUSTER_BUILD={id}");
    Ok(())
}

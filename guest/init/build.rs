fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=Cargo.toml");
    println!("cargo::rerun-if-changed=src");
    // What tree and what sources of it init is built from, for its tests to
    // know its library by: one built elsewhere, or from other sources, is
    // not the one they test.
    println!("cargo::rustc-env=VIRTAX_INIT_BUILT={}", built());
    if std::env::var_os("CARGO_FEATURE_GUEST").is_some() {
        // The C library's loader, as the guest's architecture names it.
        let architecture = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
        let loader = match architecture.as_str() {
            "x86_64" => "ld-linux-x86-64.so.2",
            "aarch64" => "ld-linux-aarch64.so.1",
            other => panic!("the guest's init is built for x86_64 or aarch64, not {other:?}"),
        };
        println!("cargo::rustc-link-arg-bins=-Wl,--dynamic-linker=/init/lib/{loader}");
        println!("cargo::rustc-link-arg-bins=-Wl,-rpath,/init/lib:/virtax/init/lib");
        println!("cargo::rustc-link-arg-cdylib=-Wl,-rpath,/init/lib:/virtax/init/lib");
    }
}

/// This tree's path and a hash of init's own sources, in hex.
fn built() -> String {
    use std::hash::{Hash, Hasher};
    let tree =
        std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo says"));
    let mut files = vec![tree.join("Cargo.toml"), tree.join("build.rs")];
    let mut ways = vec![tree.join("src")];
    while let Some(way) = ways.pop() {
        for entry in std::fs::read_dir(&way).expect("init's sources are readable") {
            let path = entry.expect("init's sources are readable").path();
            match path.is_dir() {
                true => ways.push(path),
                false => files.push(path),
            }
        }
    }
    files.sort();
    let mut hasher = std::hash::DefaultHasher::new();
    tree.hash(&mut hasher);
    for file in &files {
        file.hash(&mut hasher);
        std::fs::read(file)
            .expect("init's sources are readable")
            .hash(&mut hasher);
    }
    format!("{:016x}", hasher.finish())
}

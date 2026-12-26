fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    stamp();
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

/// The guest's crates, as `guest/crates` lists them: what init's tests know
/// its library by is a digest of their sources' bytes, each named by its
/// path in the workspace and never by where the workspace is, so that the
/// same sources give the same library in any checkout. It is written to
/// `built` in OUT_DIR, which the library and the tests include.
fn stamp() {
    use sha2::{Digest, Sha256};
    let init =
        std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo says"));
    let workspace = init.join("../..");
    let listed = std::fs::read_to_string(workspace.join("guest/crates")).expect("guest/crates");
    let crates: Vec<&str> = listed
        .lines()
        .map(|line| line.split('#').next().unwrap_or_default().trim())
        .filter(|line| !line.is_empty())
        .collect();
    println!("cargo::rerun-if-changed=../crates");
    let mut files = std::collections::BTreeSet::new();
    for each in &crates {
        let at = workspace.join(each);
        println!("cargo::rerun-if-changed={}", at.display());
        let mut ways = vec![at];
        while let Some(way) = ways.pop() {
            for entry in std::fs::read_dir(&way).expect("the guest's sources are readable") {
                let path = entry.expect("the guest's sources are readable").path();
                let named = path
                    .strip_prefix(&workspace)
                    .expect("under the workspace")
                    .to_string_lossy()
                    .into_owned();
                // A crate's tests and scripts are built into no guest file.
                let leaf = path.file_name().unwrap_or_default();
                if path.is_dir() {
                    if leaf != "tests" && leaf != "try" && leaf != "target" {
                        ways.push(path);
                    }
                } else {
                    files.insert(named);
                }
            }
        }
    }
    let mut digest = Sha256::new();
    for named in &files {
        let bytes = std::fs::read(workspace.join(named)).expect("the guest's sources are readable");
        digest.update(format!("{} {}\n", named, bytes.len()));
        digest.update(&bytes);
    }
    let hex: String = digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo says"));
    let built = format!("virtax-init built: {hex};");
    if std::fs::read_to_string(out.join("built")).ok().as_deref() != Some(built.as_str()) {
        std::fs::write(out.join("built"), built).expect("OUT_DIR is writable");
    }
}

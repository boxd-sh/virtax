use std::path::{Path, PathBuf};
use std::process::Command;

const PROGRAMS: &str = "virtax-worker-ebpf";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = PathBuf::from(std::env::var("OUT_DIR")?);
    programs(Path::new("../ebpf"), &out)
}

fn programs(crate_dir: &Path, out: &Path) -> Result<(), Box<dyn std::error::Error>> {
    for watched in [
        "src",
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        ".cargo",
        "../network/maps/src",
        "../network/maps/Cargo.toml",
    ] {
        println!(
            "cargo::rerun-if-changed={}",
            crate_dir.join(watched).display()
        );
    }
    let target = out.join("ebpf");
    let mut cargo = Command::new("cargo");
    cargo
        .current_dir(crate_dir)
        .args(["build", "--release", "--target-dir"])
        .arg(&target)
        .env(
            "CARGO_ENCODED_RUSTFLAGS",
            "-Cdebuginfo=2\x1f-Clink-arg=--btf",
        );
    for inherited in [
        "RUSTUP_TOOLCHAIN",
        "RUSTC",
        "RUSTC_WRAPPER",
        "RUSTC_WORKSPACE_WRAPPER",
        "CARGO_TARGET_DIR",
    ] {
        cargo.env_remove(inherited);
    }
    let status = cargo.status()?;
    if !status.success() {
        return Err(format!("building the packet programs failed: {status}").into());
    }
    std::fs::copy(
        target.join("bpfel-unknown-none/release").join(PROGRAMS),
        out.join(PROGRAMS),
    )?;
    Ok(())
}

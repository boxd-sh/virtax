use std::path::PathBuf;
use std::process::Command;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for input in ["go.mod", "go.sum"] {
        println!("cargo::rerun-if-changed={input}");
    }
    for entry in std::fs::read_dir(".")? {
        let path = entry?.path();
        if path.extension().is_some_and(|extension| extension == "go") {
            println!("cargo::rerun-if-changed={}", path.display());
        }
    }
    pinned_go()?;
    let out = PathBuf::from(std::env::var("OUT_DIR")?);
    let mut go = Command::new("go");
    go.args(["build", "-buildmode=c-archive", "-trimpath", "-o"])
        .arg(out.join("libvirtax_images.a"))
        .arg(".")
        .env("CGO_ENABLED", "1")
        .env("GOTOOLCHAIN", "local")
        .env("GOPROXY", "off")
        .env("GOFLAGS", "-mod=readonly");
    let target = std::env::var("TARGET")?;
    if target != std::env::var("HOST")? {
        cross(&mut go, &target)?;
    }
    let status = go.status()?;
    if !status.success() {
        return Err(format!("go build failed: {status}; ./setup fetches what it needs").into());
    }
    println!("cargo::rustc-link-search=native={}", out.display());
    println!("cargo::rustc-link-lib=static=virtax_images");
    Ok(())
}

/// Refuses a Go other than the one ./setup pins, which the archive is built
/// with alone: another Go on the PATH would build it with other bytes.
fn pinned_go() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=../../setup");
    println!("cargo::rerun-if-env-changed=PATH");
    let setup = std::fs::read_to_string("../../setup")?;
    let pinned = setup
        .lines()
        .find_map(|line| line.strip_prefix("go_version="))
        .ok_or("./setup names no go_version")?;
    let pinned = format!("go{}", pinned.trim());
    let found = Command::new("go")
        .args(["env", "GOVERSION"])
        .env("GOTOOLCHAIN", "local")
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_default();
    match found == pinned {
        true => Ok(()),
        false => Err(format!(
            "worker/images is built with {pinned}, which ./setup pins, and the go on the PATH is {}: run ./setup",
            match found.is_empty() {
                true => "none",
                false => found.as_str(),
            }
        )
        .into()),
    }
}

fn cross(go: &mut Command, target: &str) -> Result<(), Box<dyn std::error::Error>> {
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH")?.as_str() {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => return Err(format!("no Go architecture for {other}").into()),
    };
    let compiler = format!("CC_{}", target.replace('-', "_"));
    println!("cargo::rerun-if-env-changed={compiler}");
    let cc = std::env::var(&compiler)
        .map_err(|_| format!("{compiler} names no C compiler for {target}"))?;
    go.env("GOOS", "linux").env("GOARCH", arch).env("CC", cc);
    Ok(())
}

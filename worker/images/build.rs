use std::path::PathBuf;
use std::process::Command;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=go.mod");
    println!("cargo::rerun-if-changed=images.go");
    let out = PathBuf::from(std::env::var("OUT_DIR")?);
    let status = Command::new("go")
        .args(["build", "-buildmode=c-archive", "-trimpath", "-o"])
        .arg(out.join("libvirtax_images.a"))
        .arg(".")
        .env("CGO_ENABLED", "1")
        .status()?;
    if !status.success() {
        return Err(format!("go build failed: {status}").into());
    }
    println!("cargo::rustc-link-search=native={}", out.display());
    println!("cargo::rustc-link-lib=static=virtax_images");
    Ok(())
}

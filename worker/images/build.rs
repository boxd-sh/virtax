use std::path::PathBuf;
use std::process::Command;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for input in ["go.mod", "go.sum", "images.go"] {
        println!("cargo::rerun-if-changed={input}");
    }
    let out = PathBuf::from(std::env::var("OUT_DIR")?);
    let status = Command::new("go")
        .args(["build", "-buildmode=c-archive", "-trimpath", "-o"])
        .arg(out.join("libvirtax_images.a"))
        .arg(".")
        .env("CGO_ENABLED", "1")
        .env("GOTOOLCHAIN", "local")
        .env("GOPROXY", "off")
        .env("GOFLAGS", "-mod=readonly")
        .status()?;
    if !status.success() {
        return Err(format!("go build failed: {status}; ./setup fetches what it needs").into());
    }
    println!("cargo::rustc-link-search=native={}", out.display());
    println!("cargo::rustc-link-lib=static=virtax_images");
    Ok(())
}

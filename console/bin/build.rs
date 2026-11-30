use std::path::{Path, PathBuf};
use std::process::Command;

const PAGE: &str = "../spa";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let built = PathBuf::from(std::env::var("OUT_DIR")?).join("page");
    if built.exists() {
        std::fs::remove_dir_all(&built)?;
    }
    std::fs::create_dir_all(&built)?;
    if std::env::var("PROFILE")? == "release" {
        build_page(Path::new(PAGE), &built)?;
    }
    Ok(())
}

fn build_page(page: &Path, built: &Path) -> Result<(), Box<dyn std::error::Error>> {
    for watched in [
        "src",
        "index.html",
        "package.json",
        "bun.lock",
        "tsconfig.json",
        "vite.config.ts",
    ] {
        println!("cargo::rerun-if-changed={}", page.join(watched).display());
    }
    run(Command::new("bun")
        .current_dir(page)
        .args(["install", "--frozen-lockfile"]))?;
    run(Command::new("bun")
        .current_dir(page)
        .args(["run", "build", "--", "--emptyOutDir", "--outDir"])
        .arg(built))
}

fn run(command: &mut Command) -> Result<(), Box<dyn std::error::Error>> {
    let status = command.status()?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{command:?} failed: {status}").into())
    }
}

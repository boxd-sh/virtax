use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

fn files(under: &Path, into: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(under)? {
        let path = entry?.path();
        if path.is_dir() {
            files(&path, into)?;
        } else {
            into.push(path);
        }
    }
    Ok(())
}

fn build() -> Result<String, Box<dyn std::error::Error>> {
    let mut found = Vec::new();
    for under in ["src", "proto", "../machine/proto"] {
        files(Path::new(under), &mut found)?;
    }
    found.sort();
    let mut hash = Sha256::new();
    for path in found {
        hash.update(path.to_string_lossy().as_bytes());
        hash.update(std::fs::read(&path)?);
    }
    Ok(hash
        .finalize()
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=proto");
    println!("cargo::rerun-if-changed=../machine/proto");
    println!("cargo::rerun-if-changed=src");
    println!("cargo::rustc-env=VIRTAX_CLUSTER_BUILD={}", build()?);
    Ok(())
}

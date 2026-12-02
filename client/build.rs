use std::fs;
use std::path::{Path, PathBuf};

const COMPILED: [&str; 2] = ["../control/api/proto", "../machine/proto"];
const ROOTS: [&str; 3] = [
    "../control/api/proto",
    "../machine/proto",
    "../cluster/proto",
];

fn protos(directory: &Path, root: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path.is_dir() {
            protos(&path, root, found)?;
        } else if path
            .extension()
            .is_some_and(|extension| extension == "proto")
            && let Ok(relative) = path.strip_prefix(root)
        {
            found.push(relative.to_path_buf());
        }
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut found = Vec::new();
    for root in ROOTS {
        println!("cargo::rerun-if-changed={root}");
    }
    for root in COMPILED {
        protos(Path::new(root), Path::new(root), &mut found)?;
    }
    found.sort();
    found.push(PathBuf::from("google/protobuf/timestamp.proto"));
    let mut files = protox::compile(&found, ROOTS)?;
    for file in &mut files.file {
        file.source_code_info = None;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR")?).join("api.bin");
    fs::write(out, prost::Message::encode_to_vec(&files))?;
    Ok(())
}

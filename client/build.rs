use std::fs;
use std::path::{Path, PathBuf};

const WORKSPACE_COMPILED: [&str; 2] = ["../control/api/proto", "../machine/proto"];
const WORKSPACE_ROOTS: [&str; 3] = [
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
    let roots: &[&str] = if Path::new("proto").is_dir() {
        for dir in ["proto/virtax/control", "proto/virtax/machine"] {
            protos(Path::new(dir), Path::new("proto"), &mut found)?;
        }
        &["proto"]
    } else {
        for root in WORKSPACE_COMPILED {
            protos(Path::new(root), Path::new(root), &mut found)?;
        }
        &WORKSPACE_ROOTS
    };
    for root in roots {
        println!("cargo::rerun-if-changed={root}");
    }
    found.sort();
    found.push(PathBuf::from("google/protobuf/timestamp.proto"));
    let mut files = protox::compile(&found, roots)?;
    for file in &mut files.file {
        file.source_code_info = None;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR")?);
    fs::write(out.join("api.bin"), prost::Message::encode_to_vec(&files))?;
    // Whether each method takes many messages and answers many, known at build time: a call's bound is chosen by it,
    // and a table costs a call nothing, where decoding the descriptors above costs each process milliseconds.
    let mut methods = Vec::new();
    for file in &files.file {
        let package = file.package.clone().unwrap_or_default();
        for service in &file.service {
            let service_name = service.name.clone().unwrap_or_default();
            for method in &service.method {
                let path = if package.is_empty() {
                    format!(
                        "/{service_name}/{}",
                        method.name.clone().unwrap_or_default()
                    )
                } else {
                    format!(
                        "/{package}.{service_name}/{}",
                        method.name.clone().unwrap_or_default()
                    )
                };
                methods.push((
                    path,
                    method.client_streaming.unwrap_or(false),
                    method.server_streaming.unwrap_or(false),
                ));
            }
        }
    }
    methods.sort();
    let mut table = String::from("pub(crate) const STREAMING: &[(&str, bool, bool)] = &[\n");
    for (path, many_sent, many_answered) in &methods {
        table.push_str(&format!("    ({path:?}, {many_sent}, {many_answered}),\n"));
    }
    table.push_str("];\n");
    fs::write(out.join("streaming.rs"), table)?;
    Ok(())
}

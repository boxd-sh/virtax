// The cluster's build id, shared by `build.rs`, which sets it, and the
// tests of what it counts (`src/build_id_tests.rs`).

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// The directories, under the repository, whose files decide how a change is
/// applied: the cluster's sources and protocol, the crate that generates the
/// protocol's types, and the machine's protocol and the crate that generates
/// its types, which the cluster's state holds.
pub const SOURCES: &[&str] = &[
    "cluster/src",
    "cluster/proto",
    "cluster/protocol/src",
    "machine/src",
    "machine/proto",
];

/// The build scripts that make or shape what the sources build into, and
/// this file: each counted as a source.
pub const SCRIPTS: &[&str] = &[
    "cluster/build.rs",
    "cluster/build_id.rs",
    "cluster/protocol/build.rs",
    "machine/build.rs",
];

/// The names of the files under [`SOURCES`] that are not built, and so are
/// not counted; nor are hidden files and backups (`.name`, `name~`), as an
/// editor leaves, which no module can name.
pub const NOT_BUILT: &[&str] = &["LICENSE"];

/// Why the id is not counted.
#[derive(Debug, PartialEq, Eq)]
pub enum Uncounted {
    /// A file under the sources that is neither a source nor named as not
    /// built: whether it decides how a change is applied is not known.
    Unknown(String),
    Read(String),
}

impl std::fmt::Display for Uncounted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown(path) => write!(
                f,
                "{path} is neither a .rs nor a .proto file: the cluster's build id counts the files that are built; name it in NOT_BUILT in cluster/build_id.rs if it is not built"
            ),
            Self::Read(why) => f.write_str(why),
        }
    }
}

fn walk(root: &Path, under: &Path, into: &mut Vec<PathBuf>) -> Result<(), Uncounted> {
    let entries =
        std::fs::read_dir(root.join(under)).map_err(|error| Uncounted::Read(format!("{}: {error}", under.display())))?;
    for entry in entries {
        let entry = entry.map_err(|error| Uncounted::Read(format!("{}: {error}", under.display())))?;
        let path = under.join(entry.file_name());
        if root.join(&path).is_dir() {
            walk(root, &path, into)?;
            continue;
        }
        let source = path
            .extension()
            .is_some_and(|extension| extension == "rs" || extension == "proto");
        let not_built = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                NOT_BUILT.contains(&name) || name.starts_with('.') || name.ends_with('~')
            });
        match (source, not_built) {
            (true, _) => into.push(path),
            (false, true) => {}
            (false, false) => return Err(Uncounted::Unknown(path.display().to_string())),
        }
    }
    Ok(())
}

/// The files the id counts, by their paths under `root`, in order: every
/// `.rs` and `.proto` file under `sources`, and `scripts`. Any other file
/// under `sources` is refused, unless it is named in [`NOT_BUILT`].
pub fn counted(root: &Path, sources: &[&str], scripts: &[&str]) -> Result<Vec<PathBuf>, Uncounted> {
    let mut found: Vec<PathBuf> = scripts.iter().map(PathBuf::from).collect();
    for under in sources {
        walk(root, Path::new(under), &mut found)?;
    }
    found.sort();
    Ok(found)
}

/// The id: the first eight bytes, in hex, of a SHA-256 over each counted
/// file's path under `root` and its bytes, each preceded by its length.
pub fn build_id(root: &Path, sources: &[&str], scripts: &[&str]) -> Result<String, Uncounted> {
    let mut hash = Sha256::new();
    for path in counted(root, sources, scripts)? {
        let name = path.to_string_lossy().replace('\\', "/");
        let bytes = std::fs::read(root.join(&path))
            .map_err(|error| Uncounted::Read(format!("{name}: {error}")))?;
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(&bytes);
    }
    Ok(hash
        .finalize()
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

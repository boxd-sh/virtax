// The cluster's build id, shared by `build.rs`, which sets it, and the
// tests of what it counts (`src/build_id_tests.rs`).

use std::path::{Component, Path, PathBuf};
use std::process::Command;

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

/// The files counted by name: the build scripts that make or shape what the
/// sources build into, this file, and the manifests of the three crates,
/// where their edition and their dependencies' features are set.
pub const NAMED: &[&str] = &[
    "cluster/build.rs",
    "cluster/build_id.rs",
    "cluster/protocol/build.rs",
    "machine/build.rs",
    "cluster/Cargo.toml",
    "cluster/protocol/Cargo.toml",
    "machine/Cargo.toml",
];

/// The names of the files under [`SOURCES`] that are not built, and so are
/// not counted. Nor are, as no build reads them: a path with a hidden
/// component (`.name`, as `.idea/`, or emacs's lock `.#name.rs`), a symbolic
/// link, which is never followed, and the leftovers of editors and patches
/// ([`leftover`]). The versions of the dependencies (`Cargo.lock`) and the
/// toolchain are not counted either: a roll's replay gate finds a version
/// that changes how a change is applied.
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

/// Whether a file's name is an editor's or a patch's leftover: `#name#`,
/// `name~`, `name.orig`, `name.rej`, `name.bak`, `name.swp`.
pub fn leftover(name: &str) -> bool {
    (name.len() > 1 && name.starts_with('#') && name.ends_with('#'))
        || name.ends_with('~')
        || [".orig", ".rej", ".bak", ".swp"]
            .iter()
            .any(|end| name.ends_with(end))
}

/// What a file found under the sources is to the id.
enum Found {
    Counted,
    Skipped,
}

/// Judges `path`, under `root`: hidden components, symbolic links and
/// leftovers first, whatever their extension, then sources, then the files
/// named as not built; anything else is refused.
fn judge(root: &Path, path: &Path) -> Result<Found, Uncounted> {
    let hidden = path.components().any(|component| {
        matches!(component, Component::Normal(name) if name.to_string_lossy().starts_with('.'))
    });
    if hidden {
        return Ok(Found::Skipped);
    }
    let Ok(metadata) = std::fs::symlink_metadata(root.join(path)) else {
        return Ok(Found::Skipped);
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Ok(Found::Skipped);
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    if leftover(&name) {
        return Ok(Found::Skipped);
    }
    if path
        .extension()
        .is_some_and(|extension| extension == "rs" || extension == "proto")
    {
        return Ok(Found::Counted);
    }
    if NOT_BUILT.contains(&name.as_str()) {
        return Ok(Found::Skipped);
    }
    Err(Uncounted::Unknown(path.display().to_string()))
}

/// Every file under `under`, by its path under `root`, not following
/// symbolic links.
fn walk(root: &Path, under: &Path, into: &mut Vec<PathBuf>) -> Result<(), Uncounted> {
    let read = |error: std::io::Error| Uncounted::Read(format!("{}: {error}", under.display()));
    for entry in std::fs::read_dir(root.join(under)).map_err(read)? {
        let entry = entry.map_err(read)?;
        let path = under.join(entry.file_name());
        if entry.file_type().map_err(read)?.is_dir() {
            walk(root, &path, into)?;
        } else {
            into.push(path);
        }
    }
    Ok(())
}

/// Whether `root` is a git checkout: `.git` there, a directory or, in a
/// worktree, a file.
pub fn checkout(root: &Path) -> bool {
    root.join(".git").exists()
}

/// The files git names under `sources`, by their paths under `root`.
fn tracked(root: &Path, sources: &[&str]) -> Result<Vec<PathBuf>, Uncounted> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z", "--"])
        .args(sources)
        .output()
        .map_err(|error| Uncounted::Read(format!("git ls-files: {error}")))?;
    if !output.status.success() {
        return Err(Uncounted::Read(format!(
            "git ls-files: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(String::from_utf8_lossy(path).into_owned()))
        .collect())
}

/// What the id counts, and, when git could not name the files of a
/// checkout and those on disk were counted instead, why.
pub struct Counted {
    pub files: Vec<PathBuf>,
    pub not_by_git: Option<String>,
}

/// The files the id counts, by their paths under `root`, in order: `named`,
/// and every `.rs` and `.proto` file under `sources`. In a git checkout,
/// the files under `sources` are those git names, so that a file not
/// checked in changes no builder's id; outside one, or when git cannot
/// name them, those on disk. A file under `sources` of another kind is
/// refused ([`judge`]).
pub fn counted(root: &Path, sources: &[&str], named: &[&str]) -> Result<Counted, Uncounted> {
    let (mut found, mut not_by_git) = (Vec::new(), None);
    if checkout(root) {
        match tracked(root, sources) {
            Ok(tracked) => found = tracked,
            Err(why) => not_by_git = Some(why.to_string()),
        }
    }
    if !checkout(root) || not_by_git.is_some() {
        for under in sources {
            walk(root, Path::new(under), &mut found)?;
        }
    }
    let mut counted: Vec<PathBuf> = named.iter().map(PathBuf::from).collect();
    for path in found {
        if let Found::Counted = judge(root, &path)? {
            counted.push(path);
        }
    }
    counted.sort();
    counted.dedup();
    Ok(Counted {
        files: counted,
        not_by_git,
    })
}

/// The id: the first eight bytes, in hex, of a SHA-256 over each counted
/// file's path under `root` and its bytes, each preceded by its length; and
/// why git did not name the files of a checkout, if it did not.
pub fn build_id(
    root: &Path,
    sources: &[&str],
    named: &[&str],
) -> Result<(String, Option<String>), Uncounted> {
    let counted = counted(root, sources, named)?;
    let mut hash = Sha256::new();
    for path in counted.files {
        let name = path.to_string_lossy().replace('\\', "/");
        let bytes = std::fs::read(root.join(&path))
            .map_err(|error| Uncounted::Read(format!("{name}: {error}")))?;
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(&bytes);
    }
    let id = hash
        .finalize()
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok((id, counted.not_by_git))
}

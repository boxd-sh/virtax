use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use super::*;

#[derive(Debug, PartialEq, Eq)]
enum Seen {
    Directory,
    File(Vec<u8>),
    Link(PathBuf),
}

fn seen(root: &Path) -> BTreeMap<PathBuf, Seen> {
    let mut all = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory).expect("a directory") {
            let path = entry.expect("an entry").path();
            let relative = path.strip_prefix(root).expect("inside").to_path_buf();
            let kind = fs::symlink_metadata(&path).expect("metadata").file_type();
            let what = if kind.is_symlink() {
                Seen::Link(fs::read_link(&path).expect("a link"))
            } else if kind.is_dir() {
                pending.push(path.clone());
                Seen::Directory
            } else {
                Seen::File(fs::read(&path).expect("a file"))
            };
            all.insert(relative, what);
        }
    }
    all
}

fn extracted(image: &Path) -> (tempfile::TempDir, BTreeMap<PathBuf, Seen>) {
    let out = tempfile::tempdir().expect("a directory");
    let target = out.path().join("x");
    let status = Command::new("fsck.erofs")
        .arg(format!("--extract={}", target.display()))
        .arg(image)
        .status()
        .expect("fsck.erofs from erofs-utils runs");
    assert!(status.success(), "fsck.erofs finds the image sound");
    let all = seen(&target);
    (out, all)
}

fn regular(contents: &[u8], meta: Meta) -> Addition {
    Addition::Regular {
        meta,
        contents: contents.to_vec(),
    }
}

fn sample(root: &Path) {
    fs::create_dir_all(root.join("init/lib")).expect("dirs");
    fs::create_dir_all(root.join("services/web/bin")).expect("dirs");
    fs::write(root.join("init/root"), vec![7u8; 5000]).expect("write");
    fs::set_permissions(root.join("init/root"), fs::Permissions::from_mode(0o755)).expect("mode");
    fs::write(
        root.join("init/lib/libc.so.6"),
        (0..200_000u32).map(|n| n as u8).collect::<Vec<_>>(),
    )
    .expect("write");
    fs::write(root.join("init/empty"), b"").expect("write");
    fs::write(root.join("init/page"), vec![1u8; 4096]).expect("write");
    fs::write(root.join("-dash"), b"sorts before the dot").expect("write");
    symlink("libc.so.6", root.join("init/lib/libc.so")).expect("link");
    for n in 0..400 {
        fs::write(
            root.join(format!(
                "services/web/bin/a-rather-long-name-for-file-number-{n:04}"
            )),
            n.to_string(),
        )
        .expect("write");
    }
}

fn image_of(from: &[PathBuf]) -> (tempfile::TempDir, PathBuf) {
    let cache = tempfile::tempdir().expect("a directory");
    let path = Assets {
        from: from.to_vec(),
    }
    .image(cache.path())
    .expect("the image is made");
    let plain = cache.path().join("plain.erofs");
    fs::write(&plain, seen::plain(&path)).expect("written");
    (cache, plain)
}

#[test]
fn the_image_holds_every_file_of_the_directory() {
    let source = tempfile::tempdir().expect("a directory");
    sample(source.path());
    let (_cache, image) = image_of(&[source.path().to_path_buf()]);
    assert_eq!(
        fs::metadata(&image).expect("made").len() % erofs::ALIGNMENT,
        0
    );
    let (_out, inside) = extracted(&image);
    assert_eq!(inside, seen(source.path()));
}

#[test]
fn the_same_files_make_the_same_image_once() {
    let source = tempfile::tempdir().expect("a directory");
    sample(source.path());
    let cache = tempfile::tempdir().expect("a directory");
    let assets = Assets {
        from: vec![source.path().to_path_buf()],
    };
    let first = assets.image(cache.path()).expect("made");
    let second = assets.image(cache.path()).expect("made");
    assert_eq!(first, second);
    fs::write(source.path().join("init/root"), b"another").expect("write");
    assert_ne!(assets.image(cache.path()).expect("made"), first);
}

#[test]
fn a_later_directory_wins_a_clash() {
    let first = tempfile::tempdir().expect("a directory");
    let second = tempfile::tempdir().expect("a directory");
    fs::create_dir_all(first.path().join("init")).expect("dirs");
    fs::create_dir_all(second.path().join("init")).expect("dirs");
    fs::write(first.path().join("init/root"), b"first").expect("write");
    fs::write(first.path().join("init/only-first"), b"1").expect("write");
    fs::write(second.path().join("init/root"), b"second").expect("write");
    fs::create_dir_all(second.path().join("services")).expect("dirs");
    let (_cache, image) = image_of(&[first.path().to_path_buf(), second.path().to_path_buf()]);
    let (_out, inside) = extracted(&image);
    assert_eq!(
        inside[Path::new("init/root")],
        Seen::File(b"second".to_vec())
    );
    assert_eq!(
        inside[Path::new("init/only-first")],
        Seen::File(b"1".to_vec())
    );
    assert_eq!(inside[Path::new("services")], Seen::Directory);
}

#[test]
fn a_file_added_later_appears_and_nothing_else_moves() {
    let source = tempfile::tempdir().expect("a directory");
    sample(source.path());
    let out = tempfile::tempdir().expect("a directory");
    let path = out.path().join("image");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .expect("a file");
    let tree = Node::merged(&[source.path().to_path_buf()]).expect("read");
    let mut image = Image::create(&tree, Room::default(), 0, &file).expect("made");
    let before = fs::read(&path).expect("read");
    let meta = Meta {
        permissions: 0o644,
        uid: 0,
        gid: 0,
        mtime: 1_700_000_000,
        nsec: 0,
    };
    let library = vec![9u8; 10_000];
    image
        .add(&file, Path::new("init/0123abcd"), &regular(&library, meta))
        .expect("added");
    image
        .add(
            &file,
            Path::new("services/db/bin/db"),
            &regular(b"a service", meta),
        )
        .expect("added");
    for n in 0..60 {
        image
            .add(
                &file,
                Path::new(&format!("init/{n:064x}")),
                &regular(n.to_string().as_bytes(), meta),
            )
            .expect("added");
    }
    assert!(matches!(
        image.add(&file, Path::new("init/root"), &regular(b"x", meta)),
        Err(Refused::Exists(_))
    ));
    assert!(matches!(
        image.add(&file, Path::new("init/root/below"), &regular(b"x", meta)),
        Err(Refused::NotADirectory(_))
    ));
    assert!(matches!(
        image.add(&file, Path::new("../escape"), &regular(b"x", meta)),
        Err(Refused::Path(_))
    ));
    let after = fs::read(&path).expect("read");
    assert_eq!(before.len(), after.len());
    let (_out, inside) = extracted(&path);
    let mut expected = seen(source.path());
    expected.insert("init/0123abcd".into(), Seen::File(library));
    expected.insert("services/db".into(), Seen::Directory);
    expected.insert("services/db/bin".into(), Seen::Directory);
    expected.insert(
        "services/db/bin/db".into(),
        Seen::File(b"a service".to_vec()),
    );
    for n in 0..60 {
        expected.insert(
            format!("init/{n:064x}").into(),
            Seen::File(n.to_string().into_bytes()),
        );
    }
    assert_eq!(inside, expected);
    let rewritten = before
        .chunks(erofs::BLOCK as usize)
        .zip(after.chunks(erofs::BLOCK as usize))
        .filter(|(was, is)| was.iter().any(|byte| *byte != 0) && was != is)
        .count();
    assert!(
        rewritten <= 6,
        "{rewritten} blocks that held something changed"
    );
}

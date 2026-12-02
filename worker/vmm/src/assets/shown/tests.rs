use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;

use super::*;
use crate::assets::Assets;
use crate::assets::tree::Special;

fn sample(root: &Path) {
    fs::create_dir_all(root.join("init/lib")).expect("dirs");
    fs::write(root.join("init/root"), vec![7u8; 5000]).expect("write");
    fs::write(root.join("init/lib/libc.so.6"), vec![3u8; 9000]).expect("write");
}

fn seen(mapping: &Mapping) -> Vec<u8> {
    let mut bytes = vec![0; usize::try_from(mapping.bytes()).expect("fits")];
    mapping
        .0
        .get_slice(0, bytes.len())
        .expect("inside")
        .copy_to(&mut bytes);
    bytes
}

fn extracted(image: &[u8], path: &Path) -> Option<Vec<u8>> {
    let directory = tempfile::tempdir().expect("a directory");
    let file = directory.path().join("image");
    fs::write(&file, image).expect("write");
    let target = directory.path().join("x");
    let status = Command::new("fsck.erofs")
        .arg(format!("--extract={}", target.display()))
        .arg(&file)
        .status()
        .expect("fsck.erofs from erofs-utils runs");
    assert!(status.success(), "fsck.erofs finds the image sound");
    fs::read(target.join(path)).ok()
}

struct Made {
    _source: tempfile::TempDir,
    cache: tempfile::TempDir,
    assets: Assets,
    gained: tempfile::TempDir,
}

fn made() -> Made {
    let source = tempfile::tempdir().expect("a directory");
    sample(source.path());
    Made {
        assets: Assets {
            from: vec![source.path().to_path_buf()],
        },
        _source: source,
        cache: tempfile::tempdir().expect("a directory"),
        gained: tempfile::tempdir().expect("a directory"),
    }
}

impl Made {
    fn file(&self, name: &str, contents: &[u8]) -> PathBuf {
        let path = self.gained.path().join(name);
        fs::write(&path, contents).expect("write");
        path
    }

    fn image(&self) -> Vec<u8> {
        crate::assets::seen::plain(&self.assets.image(self.cache.path()).expect("made"))
    }
}

fn at(path: &str) -> Within {
    path.parse().expect("inside the assets")
}

#[test]
fn a_gained_file_is_seen_in_that_machines_mapping_only() {
    let made = made();
    let mut first = made.assets.shown(made.cache.path()).expect("shown");
    let second = made.assets.shown(made.cache.path()).expect("shown");
    let cached = made.image();
    let library = b"a newer library\n".repeat(1000);
    first
        .gain(&made.file("library", &library), &at("init/0123abcd"))
        .expect("gained");
    first
        .gain(&made.file("db", b"a service"), &at("services/db/bin/db"))
        .expect("gained");
    let mine = seen(&first.mapping());
    assert_eq!(extracted(&mine, Path::new("init/0123abcd")), Some(library));
    assert_eq!(
        extracted(&mine, Path::new("services/db/bin/db")),
        Some(b"a service".to_vec())
    );
    assert_eq!(
        extracted(&mine, Path::new("init/root")),
        Some(vec![7u8; 5000])
    );
    let theirs = seen(&second.mapping());
    assert_eq!(theirs, cached);
    assert_eq!(extracted(&theirs, Path::new("init/0123abcd")), None);
    assert_eq!(made.image(), cached);
}

#[test]
fn the_same_gains_on_a_fresh_mapping_make_the_same_bytes() {
    let made = made();
    let library = made.file("library", b"a library");
    let service = made.file("service", b"a service");
    let gained = || {
        let mut shown = made.assets.shown(made.cache.path()).expect("shown");
        shown.gain(&library, &at("init/abcd")).expect("gained");
        shown
            .gain(&service, &at("services/web/run"))
            .expect("gained");
        seen(&shown.mapping())
    };
    assert_eq!(gained(), gained());
}

#[test]
fn a_file_cannot_be_gained_where_one_is_already() {
    let made = made();
    let mut shown = made.assets.shown(made.cache.path()).expect("shown");
    let file = made.file("x", b"x");
    let before = seen(&shown.mapping());
    for taken in ["init/root", "init/root/below", "init/lib"] {
        assert!(
            matches!(shown.gain(&file, &at(taken)), Err(Ungained::AlreadyThere)),
            "{taken}"
        );
    }
    assert_eq!(seen(&shown.mapping()), before);
    shown.gain(&file, &at("init/new")).expect("gained");
    assert!(matches!(
        shown.gain(&file, &at("init/new")),
        Err(Ungained::AlreadyThere)
    ));
}

#[test]
fn a_file_that_cannot_be_read_is_not_gained() {
    let made = made();
    let mut shown = made.assets.shown(made.cache.path()).expect("shown");
    assert!(matches!(
        shown.gain(&made.gained.path().join("missing"), &at("init/x")),
        Err(Ungained::Unreadable { .. })
    ));
}

fn unpacked(image: &[u8]) -> tempfile::TempDir {
    let directory = tempfile::tempdir().expect("a directory");
    let file = directory.path().join("image");
    fs::write(&file, image).expect("write");
    let status = Command::new("fsck.erofs")
        .arg("--preserve-perms")
        .arg(format!(
            "--extract={}",
            directory.path().join("x").display()
        ))
        .arg(&file)
        .status()
        .expect("fsck.erofs from erofs-utils runs");
    assert!(status.success(), "fsck.erofs finds the image sound");
    directory
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path)
        .expect("metadata")
        .permissions()
        .mode()
        & 0o7777
}

fn tree(root: &Path) {
    fs::create_dir_all(root.join("bin")).expect("dirs");
    fs::create_dir_all(root.join("share/doc/empty")).expect("dirs");
    fs::write(root.join("bin/run"), b"#!/bin/sh\necho up\n").expect("write");
    fs::set_permissions(root.join("bin/run"), fs::Permissions::from_mode(0o750)).expect("mode");
    fs::write(root.join("share/doc/readme"), vec![5u8; 9000]).expect("write");
    fs::write(root.join("empty"), b"").expect("write");
    fs::hard_link(root.join("bin/run"), root.join("bin/again")).expect("link");
    symlink("../share/doc/readme", root.join("bin/readme")).expect("symlink");
    fs::set_permissions(root.join("share"), fs::Permissions::from_mode(0o700)).expect("mode");
}

#[test]
fn a_directory_is_gained_with_its_whole_tree() {
    let made = made();
    let mut shown = made.assets.shown(made.cache.path()).expect("shown");
    let source = made.gained.path().join("web");
    tree(&source);
    shown.gain(&source, &at("services/web")).expect("gained");
    let directory = unpacked(&seen(&shown.mapping()));
    let web = directory.path().join("x/services/web");
    assert_eq!(
        fs::read(web.join("bin/run")).expect("read"),
        b"#!/bin/sh\necho up\n"
    );
    assert_eq!(
        fs::read(web.join("bin/again")).expect("read"),
        b"#!/bin/sh\necho up\n"
    );
    assert_eq!(
        fs::symlink_metadata(web.join("bin/again"))
            .expect("metadata")
            .nlink(),
        1
    );
    assert_eq!(
        fs::read(web.join("share/doc/readme")).expect("read"),
        vec![5u8; 9000]
    );
    assert_eq!(fs::read(web.join("empty")).expect("read"), b"");
    assert!(web.join("share/doc/empty").is_dir());
    assert_eq!(
        fs::read_link(web.join("bin/readme")).expect("a symlink"),
        Path::new("../share/doc/readme")
    );
    assert_eq!(
        fs::read(web.join("bin/readme")).expect("read"),
        vec![5u8; 9000]
    );
    assert_eq!(mode(&web.join("bin/run")), 0o750);
    assert_eq!(mode(&web.join("share")), 0o700);
    assert_eq!(mode(&web), mode(&source));
    assert_eq!(
        fs::read(directory.path().join("x/init/root")).expect("read"),
        vec![7u8; 5000]
    );
}

#[test]
fn a_directory_is_gained_into_one_that_is_there() {
    let made = made();
    let mut shown = made.assets.shown(made.cache.path()).expect("shown");
    let source = made.gained.path().join("more");
    fs::create_dir_all(source.join("lib")).expect("dirs");
    fs::write(source.join("lib/libm.so.6"), b"maths").expect("write");
    fs::write(source.join("extra"), b"extra").expect("write");
    shown.gain(&source, &at("init")).expect("gained");
    let directory = unpacked(&seen(&shown.mapping()));
    let init = directory.path().join("x/init");
    assert_eq!(
        fs::read(init.join("lib/libm.so.6")).expect("read"),
        b"maths"
    );
    assert_eq!(
        fs::read(init.join("lib/libc.so.6")).expect("read"),
        vec![3u8; 9000]
    );
    assert_eq!(fs::read(init.join("extra")).expect("read"), b"extra");
    assert_eq!(fs::read(init.join("root")).expect("read"), vec![7u8; 5000]);
}

#[test]
fn a_tree_that_lands_on_anything_there_gains_nothing() {
    let made = made();
    let mut shown = made.assets.shown(made.cache.path()).expect("shown");
    let before = seen(&shown.mapping());
    let shallow = made.gained.path().join("shallow");
    fs::create_dir_all(shallow.join("fresh/deeper")).expect("dirs");
    fs::write(shallow.join("fresh/deeper/file"), b"new").expect("write");
    fs::write(shallow.join("root"), b"clash").expect("write");
    let deep = made.gained.path().join("deep");
    fs::create_dir_all(deep.join("a/b")).expect("dirs");
    fs::write(deep.join("a/b/file"), b"new").expect("write");
    fs::create_dir_all(deep.join("lib/libc.so.6")).expect("dirs");
    let linked = made.gained.path().join("linked");
    fs::create_dir_all(linked.join("lib")).expect("dirs");
    symlink("elsewhere", linked.join("lib/libc.so.6")).expect("symlink");
    for (tree, place) in [
        (&shallow, "init"),
        (&deep, "init"),
        (&linked, "init"),
        (&shallow, "init/root"),
        (&shallow, "init/root/below"),
    ] {
        assert!(
            matches!(shown.gain(tree, &at(place)), Err(Ungained::AlreadyThere)),
            "{} at {place}",
            tree.display()
        );
        assert_eq!(
            seen(&shown.mapping()),
            before,
            "{} at {place}",
            tree.display()
        );
    }
    shown.gain(&deep, &at("elsewhere")).expect("gained");
    assert!(matches!(
        shown.gain(&deep, &at("elsewhere")),
        Err(Ungained::AlreadyThere)
    ));
}

#[test]
fn a_tree_with_a_device_a_fifo_or_a_socket_gains_nothing() {
    let made = made();
    let mut shown = made.assets.shown(made.cache.path()).expect("shown");
    let before = seen(&shown.mapping());
    let source = made.gained.path().join("odd");
    fs::create_dir_all(source.join("a/b")).expect("dirs");
    fs::write(source.join("a/first"), b"first").expect("write");
    let fifo = source.join("a/b/pipe");
    let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).expect("a name");
    // SAFETY: name is a NUL-terminated path that outlives the call.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o644) }, 0);
    match shown.gain(&source, &at("services/odd")) {
        Err(Ungained::Special {
            file,
            kind: Special::Fifo,
        }) => assert_eq!(file, fifo),
        other => panic!("{other:?}"),
    }
    fs::remove_file(&fifo).expect("removed");
    let socket = source.join("a/b/socket");
    let _listening = std::os::unix::net::UnixListener::bind(&socket).expect("bound");
    match shown.gain(&source, &at("services/odd")) {
        Err(Ungained::Special {
            file,
            kind: Special::Socket,
        }) => assert_eq!(file, socket),
        other => panic!("{other:?}"),
    }
    match shown.gain(Path::new("/dev/null"), &at("services/null")) {
        Err(Ungained::Special {
            file,
            kind: Special::Character,
        }) => {
            assert_eq!(file, Path::new("/dev/null"));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(seen(&shown.mapping()), before);
}

#[test]
fn a_symlink_named_as_the_file_is_followed() {
    let made = made();
    let mut shown = made.assets.shown(made.cache.path()).expect("shown");
    let source = made.gained.path().join("web");
    tree(&source);
    let link = made.gained.path().join("current");
    symlink(&source, &link).expect("symlink");
    let file = made.gained.path().join("file-link");
    symlink(source.join("share/doc/readme"), &file).expect("symlink");
    shown.gain(&link, &at("services/web")).expect("gained");
    shown.gain(&file, &at("init/readme")).expect("gained");
    let directory = unpacked(&seen(&shown.mapping()));
    let x = directory.path().join("x");
    assert!(x.join("services/web").is_dir());
    assert_eq!(
        fs::read(x.join("services/web/bin/run")).expect("read"),
        b"#!/bin/sh\necho up\n"
    );
    assert!(
        fs::symlink_metadata(x.join("init/readme"))
            .expect("metadata")
            .is_file()
    );
    assert_eq!(
        fs::read(x.join("init/readme")).expect("read"),
        vec![5u8; 9000]
    );
}

#[test]
fn a_tree_without_room_gains_nothing() {
    let made = made();
    let mut shown = made.assets.shown(made.cache.path()).expect("shown");
    let before = seen(&shown.mapping());
    let many = made.gained.path().join("many");
    fs::create_dir_all(&many).expect("dirs");
    for n in 0..4200 {
        fs::write(many.join(n.to_string()), b"").expect("write");
    }
    assert!(matches!(
        shown.gain(&many, &at("services/many")),
        Err(Ungained::Full(_))
    ));
    assert_eq!(seen(&shown.mapping()), before);
    let large = made.gained.path().join("large");
    fs::create_dir_all(&large).expect("dirs");
    let file = fs::File::create(large.join("sparse")).expect("created");
    file.set_len(1 << 30).expect("sized");
    assert!(matches!(
        shown.gain(&large, &at("services/large")),
        Err(Ungained::Full(_))
    ));
    assert_eq!(seen(&shown.mapping()), before);
}

#[test]
fn only_a_path_inside_the_assets_is_a_place() {
    for good in ["init/abc", "a", "services/web/bin/run", "-x/..y"] {
        assert!(good.parse::<Within>().is_ok(), "{good}");
    }
    let long = "x".repeat(256);
    for bad in [
        "",
        "/init/abc",
        "init/",
        "init//abc",
        "./init",
        "init/../x",
        "..",
        "a\0b",
        long.as_str(),
    ] {
        assert!(bad.parse::<Within>().is_err(), "{bad:?}");
    }
}

#[test]
fn assets_opened_again_from_their_file_gain_as_the_made_ones_do() {
    let made = made();
    let mut shown = made.assets.shown(made.cache.path()).expect("shown");
    let (name, file) = shown.seen(made.cache.path()).expect("seen");
    let mut again = Shown::open_as(&file, &name).expect("opened again");
    let library = b"a library gained after a carry-on\n".repeat(300);
    let file = made.file("library", &library);
    again.gain(&file, &at("init/4567ef01")).expect("gained");
    shown.gain(&file, &at("init/4567ef01")).expect("gained");
    let carried = seen(&again.mapping());
    assert_eq!(
        extracted(&carried, Path::new("init/4567ef01")),
        Some(library)
    );
    assert!(
        carried == seen(&shown.mapping()),
        "the same gain makes the same bytes"
    );
}

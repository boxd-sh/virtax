use super::scratch_emptied;

/// What a make left in scratch when its process ended is gone once the maker
/// is made again; what else is there stays.
#[test]
fn what_a_make_left_in_scratch_is_gone_once_the_maker_is_made() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let scratch = directory.path().join("scratch");
    let left = scratch.join(format!("{}abc123", virtax_images::SCRATCH_PREFIX));
    std::fs::create_dir_all(left.join("engine")).expect("a make's directory");
    std::fs::write(left.join("disk"), vec![1; 4096]).expect("its bytes");
    std::fs::write(left.join("engine").join("log"), vec![2; 4096]).expect("its log");
    std::fs::write(scratch.join("other"), b"kept").expect("another file");
    scratch_emptied(&scratch).expect("scratch is emptied");
    assert!(!left.exists(), "the make's directory is gone");
    assert_eq!(
        std::fs::read(scratch.join("other")).expect("the other file"),
        b"kept"
    );
    scratch_emptied(&directory.path().join("none")).expect("no scratch yet is nothing to do");
}

use std::io::Write;
use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::*;

/// A log written as fast as threads can, with a child of the process writing
/// to the same file beside them, turns again and again: at no moment does it
/// hold much more than its bound, nor what is aside; and once the writers
/// stop, every line written since the last turn but one is in the log or
/// aside, in order, the very last among them.
#[test]
fn a_log_written_without_end_stays_bounded_and_keeps_its_last_lines() {
    const MOST: u64 = 256 << 10;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("vmm.test.log");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .read(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    let log = Arc::new(Bounded::on(file.as_raw_fd(), path.clone(), MOST).expect("a file"));
    let stop = Arc::new(AtomicBool::new(false));
    let next = Arc::new(AtomicU64::new(0));
    let writers: Vec<_> = (0..4)
        .map(|_| {
            let (log, stop, next) = (log.clone(), stop.clone(), next.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let mut line = log.line();
                    let at = next.fetch_add(1, Ordering::SeqCst);
                    writeln!(
                        line,
                        "line {at:012} of the machine's lines, written as a vmm writes them"
                    )
                    .unwrap();
                }
            })
        })
        .collect();
    // A child writes to the same file, as an ip a vmm runs writes its errors.
    // Its stderr is the log's open file, as a vmm's children's is.
    let mut child = std::process::Command::new("sh")
        .arg("-c")
        .arg("i=0; while [ $i -lt 2000 ]; do echo child $i >&2; i=$((i+1)); done")
        .stderr(file.try_clone().unwrap())
        .spawn()
        .unwrap();
    let began = std::time::Instant::now();
    let mut largest = 0;
    let mut largest_aside = 0;
    while began.elapsed() < std::time::Duration::from_secs(2) {
        largest = largest.max(std::fs::metadata(&path).unwrap().len());
        if let Ok(kept) = std::fs::metadata(aside(&path)) {
            largest_aside = largest_aside.max(kept.len());
        }
    }
    stop.store(true, Ordering::Relaxed);
    for writer in writers {
        writer.join().unwrap();
    }
    child.wait().unwrap();
    let written = next.load(Ordering::SeqCst);
    assert!(
        written * 60 > 4 * MOST,
        "the log turned several times: {written} lines"
    );
    let slack = 64 << 10;
    assert!(largest <= MOST + slack, "the log held {largest} bytes");
    assert!(
        largest_aside <= MOST + slack,
        "aside held {largest_aside} bytes"
    );
    let lines = |of: &Path| -> Vec<u64> {
        std::fs::read_to_string(of)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.strip_prefix("line ")?.split(' ').next()?.parse().ok())
            .collect()
    };
    let before = lines(&aside(&path));
    let now = lines(&path);
    assert!(
        std::fs::metadata(aside(&path)).unwrap().len() >= MOST / 2,
        "what was in the log before its last turn is aside"
    );
    if let (Some(last_aside), Some(first_now)) = (before.last(), now.first()) {
        assert_eq!(
            last_aside + 1,
            *first_now,
            "the log goes on where aside ends"
        );
    }
    let mut kept = before;
    kept.extend(now);
    assert_eq!(kept.last(), Some(&(written - 1)), "the last line is kept");
    let first = kept[0];
    assert_eq!(
        kept,
        (first..written).collect::<Vec<_>>(),
        "no line is lost or cut between what is aside and the log"
    );
    let mode = std::os::unix::fs::PermissionsExt::mode(
        &std::fs::metadata(aside(&path)).unwrap().permissions(),
    );
    assert_eq!(mode & 0o777, 0o600);
}

/// What is aside is made anew: a link at its name is taken away, never
/// followed, and what it pointed at is left as it was.
#[test]
fn a_link_at_the_name_aside_is_never_followed() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("vmm.test.log");
    let target = directory.path().join("elsewhere");
    std::fs::write(&target, b"not the vmm's").unwrap();
    std::os::unix::fs::symlink(&target, aside(&path)).unwrap();
    let file = std::fs::OpenOptions::new()
        .write(true)
        .read(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    let log = Bounded::on(file.as_raw_fd(), path.clone(), 64).unwrap();
    for _ in 0..4 {
        let mut line = log.line();
        writeln!(line, "a line of forty bytes, give or take...").unwrap();
    }
    assert_eq!(std::fs::read(&target).unwrap(), b"not the vmm's");
    assert!(
        !std::fs::symlink_metadata(aside(&path))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

/// A panic's lines, written as the vmm's hook writes them (with no turn under
/// way), are whole in the log or aside however fast the log turns beside
/// them: the last lines before a vmm's end are never cut.
#[test]
fn a_panic_while_the_log_turns_is_written_whole() {
    const MOST: u64 = 64 << 10;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("vmm.panic.log");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .read(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    let log: &'static Bounded = Box::leak(Box::new(
        Bounded::on(file.as_raw_fd(), path.clone(), MOST).unwrap(),
    ));
    let before = Arc::new(std::panic::take_hook());
    let passed = before.clone();
    let seen = Arc::new(std::sync::Mutex::new(String::new()));
    let seen_then = seen.clone();
    let (log_path, aside_path) = (path.clone(), aside(&path));
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().name() == Some("a-vmm-thread-that-panics") {
            log.whole(|| {
                let mut line = log.line();
                let said = info.payload().downcast_ref::<&str>().copied().unwrap_or("?");
                writeln!(line, "thread 'a-vmm-thread-that-panics' panicked: {said}\nnote: the last line of this panic").unwrap();
                // What the log holds as the vmm ends, read before any turn.
                *seen_then.lock().unwrap() = format!(
                    "{}{}",
                    std::fs::read_to_string(&aside_path).unwrap_or_default(),
                    std::fs::read_to_string(&log_path).unwrap()
                );
            });
        } else {
            passed(info);
        }
    }));
    let stop = Arc::new(AtomicBool::new(false));
    let writer = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let mut line = log.line();
                writeln!(
                    line,
                    "a line the machine makes the vmm write again and again"
                )
                .unwrap();
            }
        })
    };
    std::thread::sleep(std::time::Duration::from_millis(50));
    let panicked = std::thread::Builder::new()
        .name("a-vmm-thread-that-panics".into())
        .spawn(|| panic!("a fault of the vmm's own"))
        .unwrap()
        .join();
    assert!(panicked.is_err());
    std::thread::sleep(std::time::Duration::from_millis(5));
    stop.store(true, Ordering::Relaxed);
    writer.join().unwrap();
    let _ = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| before(info)));
    let kept = seen.lock().unwrap().clone();
    assert!(
        kept.lines().all(|line| line.is_empty()
            || line.starts_with("a line the machine")
            || line.starts_with("thread '")
            || line.starts_with("note: ")),
        "no line is cut"
    );
    assert!(
        kept.contains("panicked: a fault of the vmm's own\nnote: the last line of this panic\n"),
        "the panic is kept whole"
    );
}

/// A log whose turn fails (here, a directory at the name aside, which cannot
/// be taken away) stays bounded all the same: it is cut back where it is,
/// says so, and goes on.
#[test]
fn a_log_that_cannot_be_kept_aside_is_cut_and_stays_bounded() {
    const MOST: u64 = 16 << 10;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("vmm.test.log");
    std::fs::create_dir(aside(&path)).unwrap();
    std::fs::write(aside(&path).join("inside"), b"kept").unwrap();
    let file = std::fs::OpenOptions::new()
        .write(true)
        .read(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    let log = Bounded::on(file.as_raw_fd(), path.clone(), MOST).unwrap();
    let mut largest = 0;
    for at in 0..5000 {
        let mut line = log.line();
        writeln!(line, "line {at:06} of a machine that writes without end").unwrap();
        drop(line);
        largest = largest.max(std::fs::metadata(&path).unwrap().len());
    }
    assert!(largest <= MOST + 1024, "the log held {largest} bytes");
    let now = std::fs::read_to_string(&path).unwrap();
    assert!(
        now.starts_with("the vmm's log cannot be kept aside ("),
        "the cut is said first: {}",
        &now[..now.len().min(200)]
    );
    assert!(
        now.trim_end()
            .ends_with("line 004999 of a machine that writes without end")
    );
    assert_eq!(std::fs::read(aside(&path).join("inside")).unwrap(), b"kept");
}

/// A turn keeps the log aside by its name and writes on into a new file at
/// the log's name: no byte is copied, and the file aside is the very one
/// the log was.
#[test]
fn a_turn_keeps_the_log_itself_aside_and_writes_on_into_a_new_file() {
    use std::os::unix::fs::MetadataExt;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("vmm.test.log");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .read(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    let before = std::fs::metadata(&path).unwrap().ino();
    let log = Bounded::on(file.as_raw_fd(), path.clone(), 200).unwrap();
    for at in 0..8 {
        let mut line = log.line();
        writeln!(line, "line {at} of forty bytes, give or take.").unwrap();
    }
    assert_eq!(std::fs::metadata(aside(&path)).unwrap().ino(), before);
    assert_ne!(std::fs::metadata(&path).unwrap().ino(), before);
    assert_eq!(
        file.metadata().unwrap().ino(),
        std::fs::metadata(&path).unwrap().ino(),
        "the descriptor is the new file"
    );
    let now = std::fs::read_to_string(&path).unwrap();
    let then = std::fs::read_to_string(aside(&path)).unwrap();
    assert!(now.contains("line 7 "), "now: {now:?} aside: {then:?}");
    let mode =
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&path).unwrap().permissions());
    assert_eq!(mode & 0o777, 0o600);
}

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
                    write!(
                        line,
                        "line {at:012} of the machine's lines, written as a vmm writes them\n"
                    )
                    .unwrap();
                }
            })
        })
        .collect();
    // A child writes to the same file, as an ip a vmm runs writes its errors.
    let child_fd = file.as_raw_fd();
    let mut child = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!(
            "i=0; while [ $i -lt 2000 ]; do echo child $i >&{child_fd}; i=$((i+1)); done"
        ))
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
        write!(line, "a line of forty bytes, give or take...\n").unwrap();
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
                write!(line, "thread 'a-vmm-thread-that-panics' panicked: {said}\nnote: the last line of this panic\n").unwrap();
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
                write!(
                    line,
                    "a line the machine makes the vmm write again and again\n"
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

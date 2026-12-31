use std::collections::VecDeque;
use std::io;
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use tokio::sync::watch;
use virtax_init_proto::init::{Line, Stream};

pub const KEPT: usize = 10_000;
/// The most of the lines' text the log keeps, all of them together: the
/// oldest are let go until both bounds hold, so that a command that writes
/// long lines costs its machine no more than one that writes short ones
/// (public 3177). The bound of a kept command's own output.
pub const KEPT_BYTES: usize = 4 << 20;
/// The longest line kept, in bytes of its text: a longer one goes on as the
/// next line, split at a character's edge and never inside one, nothing of it
/// left out ([`split_at`]); bytes that are no text count as the replacement
/// character each run of them is made, so they are bounded as text is.
pub const LONGEST: usize = 16 * 1024;

pub struct Log {
    lines: Mutex<Kept>,
    /// The number the next line written will have: a follower waits on it.
    written: watch::Sender<u64>,
}

/// The lines kept, how many bytes of text they hold, and the number the next
/// one written will have: every line pushed is numbered, one more than the
/// last, so the first kept is numbered `next - lines.len()` however many a
/// push lets go.
struct Kept {
    lines: VecDeque<Line>,
    bytes: usize,
    next: u64,
}

impl Kept {
    fn push(&mut self, line: Line) {
        self.bytes += line.line.len();
        self.lines.push_back(line);
        self.next += 1;
        while self.lines.len() > KEPT || self.bytes > KEPT_BYTES {
            let Some(oldest) = self.lines.pop_front() else {
                break;
            };
            self.bytes -= oldest.line.len();
        }
    }
}

/// How many lines a follower takes from the log at once, and how many bytes
/// of their text at most (one line always, whatever its length): what a slow
/// follower holds of the machine's memory while its caller takes them.
const TAKEN_AT_ONCE: usize = 256;
const TAKEN_BYTES_AT_ONCE: usize = 256 << 10;

/// What a follower of the log is handed next.
pub enum Followed {
    /// The lines written after the last it was handed, in order.
    Lines(Vec<Line>),
    /// How many lines were written after the last it was handed that the log
    /// no longer keeps: it goes on from the first kept.
    LeftOut(u64),
    /// The log is gone: nothing more is written to it.
    Closed,
}

/// One reader of the lines as they are written, at its own pace: it takes
/// them from those the log keeps, so it misses only what the log no longer
/// keeps by the time it reads, and is told how many.
pub struct Following {
    log: std::sync::Weak<Log>,
    next: u64,
    written: watch::Receiver<u64>,
}

impl Following {
    /// The number of the next line it is handed.
    pub fn at(&self) -> u64 {
        self.next
    }

    pub async fn next(&mut self) -> Followed {
        loop {
            self.written.borrow_and_update();
            let Some(log) = self.log.upgrade() else {
                return Followed::Closed;
            };
            {
                let kept = log.lines.lock().unwrap_or_else(PoisonError::into_inner);
                let first = kept.next - kept.lines.len() as u64;
                if self.next < first {
                    let left_out = first - self.next;
                    self.next = first;
                    return Followed::LeftOut(left_out);
                }
                if self.next < kept.next {
                    let from = usize::try_from(self.next - first).unwrap_or(usize::MAX);
                    let mut bytes = 0;
                    let lines: Vec<Line> = kept
                        .lines
                        .iter()
                        .skip(from)
                        .take(TAKEN_AT_ONCE)
                        .take_while(|line| {
                            let first = bytes == 0;
                            bytes += line.line.len().max(1);
                            first || bytes <= TAKEN_BYTES_AT_ONCE
                        })
                        .cloned()
                        .collect();
                    self.next += lines.len() as u64;
                    return Followed::Lines(lines);
                }
            }
            drop(log);
            if self.written.changed().await.is_err() {
                return Followed::Closed;
            }
        }
    }
}

/// Where the raw bytes of a line are split so that each piece's text is at
/// most [`LONGEST`] bytes: at a character's edge, never inside one, a run of
/// bytes that are no text counting as the replacement character it is made
/// (public 3177). None while the text of `raw` fits; `whole` says that no
/// more bytes come, so that a character not yet finished at the end is
/// taken as it stands rather than waited for.
fn split_at(raw: &[u8], whole: bool) -> Option<usize> {
    let mut text = 0;
    let mut at = 0;
    for chunk in raw.utf8_chunks() {
        for character in chunk.valid().chars() {
            if text + character.len_utf8() > LONGEST {
                return Some(at);
            }
            text += character.len_utf8();
            at += character.len_utf8();
        }
        let invalid = chunk.invalid();
        if invalid.is_empty() {
            continue;
        }
        // An unfinished character at the very end may yet be finished by
        // the bytes that follow it.
        if !whole && at + invalid.len() == raw.len() && invalid.len() < 4 {
            return None;
        }
        let replacement = char::REPLACEMENT_CHARACTER.len_utf8();
        if text + replacement > LONGEST {
            return Some(at);
        }
        text += replacement;
        at += invalid.len();
    }
    None
}

/// `raw` as kept: split into pieces whose text is at most [`LONGEST`] bytes
/// ([`split_at`]), each made text, nothing of it left out.
fn pieces(mut raw: &[u8]) -> Vec<String> {
    let mut pieces = Vec::new();
    while let Some(at) = split_at(raw, true) {
        let (piece, rest) = raw.split_at(at);
        pieces.push(String::from_utf8_lossy(piece).into_owned());
        raw = rest;
    }
    pieces.push(String::from_utf8_lossy(raw).into_owned());
    pieces
}

impl Log {
    pub fn new(kept: Vec<Line>) -> Arc<Self> {
        let mut lines = Kept {
            lines: VecDeque::new(),
            bytes: 0,
            next: 0,
        };
        for line in kept {
            if line.line.len() <= LONGEST {
                lines.push(line);
                continue;
            }
            for piece in pieces(line.line.as_bytes()) {
                lines.push(Line {
                    line: piece,
                    ..line.clone()
                });
            }
        }
        let next = lines.next;
        Arc::new(Self {
            lines: Mutex::new(lines),
            written: watch::Sender::new(next),
        })
    }

    /// Keeps `text` as the command wrote it: one line, or more where its
    /// text is longer than [`LONGEST`], split at a character's edge.
    pub fn write(&self, stream: Stream, text: &[u8]) {
        let at = Some(prost_types::Timestamp::from(SystemTime::now()));
        for piece in pieces(text) {
            let line = Line {
                at,
                stream: stream.into(),
                line: piece,
            };
            tracing::debug!(?stream, line = %line.line, "the command wrote");
            let next = {
                let mut kept = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
                kept.push(line);
                kept.next
            };
            self.written.send_replace(next);
        }
    }

    /// A follower from the first of the lines kept, or of the last `tail`
    /// of them, and the number the next line written will have: what is
    /// kept now is the follower's up to it. Nothing is copied here: the
    /// follower takes the lines in batches, as it takes those written after.
    pub fn from(self: &Arc<Self>, tail: Option<u64>) -> (Following, u64) {
        let kept = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
        let held = kept.lines.len() as u64;
        let from = kept.next - tail.map_or(held, |tail| tail.min(held));
        (
            Following {
                log: Arc::downgrade(self),
                next: from,
                written: self.written.subscribe(),
            },
            kept.next,
        )
    }

    /// The lines kept, or only the last `tail` of them, and a follower that
    /// goes on from just after them: for tests, which read what was kept
    /// whole (the logs call takes it in batches, [`Log::from`]).
    #[cfg(test)]
    pub fn read(self: &Arc<Self>, tail: Option<u64>) -> (Vec<Line>, Following) {
        let kept = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
        let skip = tail
            .and_then(|tail| usize::try_from(tail).ok())
            .map_or(0, |tail| kept.lines.len().saturating_sub(tail));
        (
            kept.lines.iter().skip(skip).cloned().collect(),
            Following {
                log: Arc::downgrade(self),
                next: kept.next,
                written: self.written.subscribe(),
            },
        )
    }

    pub fn kept(&self) -> Vec<Line> {
        self.lines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .lines
            .iter()
            .cloned()
            .collect()
    }
}

pub fn pump(
    log: Arc<Log>,
    stream: Stream,
    from: OwnedFd,
) -> io::Result<tokio::task::JoinHandle<()>> {
    let from = crate::channel::own(from)?;
    Ok(tokio::spawn(async move {
        let mut pending = Vec::new();
        let mut buffer = vec![0u8; 8192];
        loop {
            match crate::channel::read(&from, &mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    pending.extend_from_slice(buffer.get(..read).unwrap_or_default());
                    while let Some(end) = pending.iter().position(|byte| *byte == b'\n') {
                        let line: Vec<u8> = pending.drain(..=end).collect();
                        log.write(stream, line.get(..end).unwrap_or_default());
                    }
                    // A line longer than its text may be goes on as the next,
                    // split at a character's edge, never inside one.
                    while let Some(at) = split_at(&pending, false) {
                        let line: Vec<u8> = pending.drain(..at).collect();
                        log.write(stream, &line);
                    }
                }
            }
        }
        if !pending.is_empty() {
            log.write(stream, &pending);
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_keeps_the_last_lines_and_tails_them() {
        let log = Log::new(Vec::new());
        for number in 0..KEPT + 5 {
            log.write(Stream::Output, number.to_string().as_bytes());
        }
        let (all, _) = log.read(None);
        assert_eq!(all.len(), KEPT);
        assert_eq!(all.first().map(|line| line.line.as_str()), Some("5"));
        let (last, _) = log.read(Some(2));
        let last: Vec<_> = last.into_iter().map(|line| line.line).collect();
        assert_eq!(last, vec![(KEPT + 3).to_string(), (KEPT + 4).to_string()]);
    }

    fn kept_bytes(log: &Log) -> usize {
        log.kept().iter().map(|line| line.line.len()).sum()
    }

    /// Long lines are kept within the log's bytes, not 10,000 of them
    /// whatever their length (public 3177).
    #[test]
    fn the_log_keeps_no_more_than_its_bytes_of_long_lines() {
        let log = Log::new(Vec::new());
        let long = vec![b'x'; LONGEST];
        for _ in 0..KEPT {
            log.write(Stream::Output, &long);
        }
        assert!(
            kept_bytes(&log) <= KEPT_BYTES,
            "{} bytes kept",
            kept_bytes(&log)
        );
        assert_eq!(log.read(None).0.len(), KEPT_BYTES / LONGEST);
    }

    /// What `raw`, written by a command to its output and the output then
    /// closed, is kept as: the lines, in order.
    async fn pumped(raw: Vec<u8>) -> Vec<String> {
        let log = Log::new(Vec::new());
        let (reading, mut writing) = std::io::pipe().expect("a pipe");
        let pumping =
            pump(Arc::clone(&log), Stream::Output, OwnedFd::from(reading)).expect("the pump");
        std::thread::spawn(move || {
            use std::io::Write as _;
            let _ = writing.write_all(&raw);
        })
        .join()
        .expect("written");
        pumping.await.expect("the pump ends");
        log.read(None).0.into_iter().map(|line| line.line).collect()
    }

    /// A character across the edge of a line's text goes on whole as the
    /// next line's first, never kept as the replacement character (public
    /// 3177: 16,383 bytes of text, then a character of two).
    #[tokio::test]
    async fn a_character_across_a_line_s_edge_goes_on_whole_as_the_next() {
        let mut raw = vec![b'a'; LONGEST - 1];
        raw.extend_from_slice("ébbb".as_bytes());
        let lines = pumped(raw).await;
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "a".repeat(LONGEST - 1));
        assert_eq!(lines[1], "ébbb");
    }

    /// A character that comes in two reads, the first ending a line's 16 KiB
    /// of text but for that character, is waited for and kept whole on its
    /// line: a line no longer than 16 KiB of text never goes on as the next
    /// (16,382 bytes of text, then a character of two across two reads).
    #[tokio::test]
    async fn a_character_split_across_two_reads_is_waited_for_and_kept_on_its_line() {
        use std::io::Write as _;
        use std::os::fd::AsRawFd as _;
        let log = Log::new(Vec::new());
        let (reading, mut writing) = std::io::pipe().expect("a pipe");
        let watching = reading.try_clone().expect("the read end again");
        let pumping =
            pump(Arc::clone(&log), Stream::Output, OwnedFd::from(reading)).expect("the pump");
        let e = "é".as_bytes();
        let mut first = vec![b'a'; LONGEST - 2];
        first.push(e[0]);
        writing.write_all(&first).expect("the first read's bytes");
        // Until the pump has taken them: nothing of them left in the pipe.
        let started = std::time::Instant::now();
        loop {
            let mut unread: libc::c_int = 0;
            // SAFETY: FIONREAD writes the pipe's unread count to `unread`, a
            // c_int of ours, on a descriptor this test holds open.
            let asked =
                unsafe { libc::ioctl(watching.as_raw_fd(), libc::FIONREAD, &raw mut unread) };
            assert_eq!(asked, 0, "the pipe's unread bytes are asked");
            if unread == 0 {
                break;
            }
            assert!(
                started.elapsed() < std::time::Duration::from_secs(10),
                "the pump reads nothing"
            );
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        writing
            .write_all(&[e[1], b'z', b'\n'])
            .expect("the second read's bytes");
        drop(writing);
        pumping.await.expect("the pump ends");
        let lines: Vec<String> = log.read(None).0.into_iter().map(|line| line.line).collect();
        assert_eq!(
            lines.len(),
            2,
            "{:?}",
            lines.iter().map(String::len).collect::<Vec<_>>()
        );
        assert_eq!(lines[0].len(), LONGEST);
        assert!(lines[0].ends_with('é'));
        assert_eq!(lines[1], "z");
    }

    /// Text longer than a line goes on as the next lines, nothing left out.
    #[tokio::test]
    async fn text_longer_than_a_line_goes_on_as_the_next_lines_whole() {
        let lines = pumped(vec![b'x'; 40_000]).await;
        let lengths: Vec<usize> = lines.iter().map(String::len).collect();
        assert_eq!(lengths, [LONGEST, LONGEST, 40_000 - 2 * LONGEST]);
    }

    /// Bytes that are no text are kept as the replacement character, a run of
    /// them split as text is, none left out: each line at most a line's text.
    #[tokio::test]
    async fn bytes_that_are_no_text_are_kept_each_as_the_replacement_character() {
        let lines = pumped(vec![0xff; 40_000]).await;
        assert!(lines.iter().all(|line| line.len() <= LONGEST));
        let characters: usize = lines.iter().map(|line| line.chars().count()).sum();
        assert_eq!(
            characters, 40_000,
            "every byte kept as the replacement character"
        );
        assert!(
            lines
                .iter()
                .all(|line| line.chars().all(|c| c == '\u{fffd}'))
        );
    }

    /// Short lines are still kept 10,000 deep.
    #[test]
    fn short_lines_are_still_kept_ten_thousand_deep() {
        let log = Log::new(Vec::new());
        for number in 0..KEPT + 1 {
            log.write(Stream::Output, format!("{number:0>100}").as_bytes());
        }
        assert_eq!(log.read(None).0.len(), KEPT);
    }

    /// Lines handed over by another library are bounded as written ones are.
    #[test]
    fn lines_handed_over_are_kept_within_the_same_bounds() {
        let handed: Vec<Line> = (0..KEPT)
            .map(|_| Line {
                line: "y".repeat(3 * LONGEST),
                ..Line::default()
            })
            .collect();
        let log = Log::new(handed);
        assert!(kept_bytes(&log) <= KEPT_BYTES);
        assert!(
            log.read(None)
                .0
                .iter()
                .all(|line| line.line.len() <= LONGEST)
        );
        let one = Log::new(vec![Line {
            line: "y".repeat(3 * LONGEST),
            ..Line::default()
        }]);
        assert_eq!(kept_bytes(&one), 3 * LONGEST, "nothing of it left out");
    }

    /// A follower that reads nothing while 5,000 lines are written, fewer
    /// than the log keeps, gets every one of them, in order, when it reads
    /// again (public 3176).
    #[tokio::test]
    async fn a_slow_follower_gets_every_line_the_log_still_keeps() {
        let log = Log::new(Vec::new());
        let (_, mut following) = log.read(None);
        for number in 0..5_000 {
            log.write(Stream::Output, number.to_string().as_bytes());
        }
        let mut came = Vec::new();
        while came.len() < 5_000 {
            match tokio::time::timeout(std::time::Duration::from_secs(1), following.next()).await {
                Ok(Followed::Lines(lines)) => came.extend(lines.into_iter().map(|line| line.line)),
                Ok(Followed::LeftOut(left_out)) => {
                    panic!("{left_out} lines left out after {} came", came.len())
                }
                Ok(Followed::Closed) => panic!("the follow ended after {} lines", came.len()),
                Err(_) => panic!("the follow stood still after {} lines", came.len()),
            }
        }
        let written: Vec<String> = (0..5_000).map(|number: u32| number.to_string()).collect();
        assert_eq!(came, written);
    }

    #[tokio::test]
    async fn a_follower_gets_what_is_written_after_it_read() {
        let log = Log::new(Vec::new());
        log.write(Stream::Output, b"before");
        let (before, mut after) = log.read(None);
        log.write(Stream::Errors, b"after");
        assert_eq!(before.len(), 1);
        let Followed::Lines(lines) =
            tokio::time::timeout(std::time::Duration::from_secs(1), after.next())
                .await
                .expect("at once")
        else {
            panic!("no line");
        };
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].line, "after");
        assert_eq!(lines[0].stream, i32::from(Stream::Errors));
    }

    /// A follower that falls further behind than the log keeps is told how
    /// many lines it missed, and goes on from the first kept: never a gap it
    /// is not told of.
    #[tokio::test]
    async fn a_follower_behind_by_more_than_the_log_keeps_is_told_how_many_it_missed() {
        let log = Log::new(Vec::new());
        let (_, mut following) = log.read(None);
        for number in 0..KEPT + 7 {
            log.write(Stream::Output, number.to_string().as_bytes());
        }
        assert!(matches!(following.next().await, Followed::LeftOut(7)));
        let Followed::Lines(lines) = following.next().await else {
            panic!("no lines after the left out");
        };
        assert_eq!(lines[0].line, "7");
    }

    /// A follower's batch holds no more than its bytes of long lines, and
    /// one line however long: N slow followers hold N batches at most.
    #[tokio::test]
    async fn a_follower_takes_no_more_than_its_bytes_at_once() {
        let log = Log::new(Vec::new());
        let (_, mut following) = log.read(None);
        let long = vec![b'x'; 16 * 1024];
        for _ in 0..100 {
            log.write(Stream::Output, &long);
        }
        let mut came = 0;
        while came < 100 {
            let Followed::Lines(lines) = following.next().await else {
                panic!("no lines after {came}");
            };
            let bytes: usize = lines.iter().map(|line| line.line.len()).sum();
            assert!(!lines.is_empty());
            assert!(
                bytes <= TAKEN_BYTES_AT_ONCE,
                "a batch of {bytes} bytes, {} lines",
                lines.len()
            );
            came += lines.len();
        }
        assert_eq!(came, 100);
    }

    /// A follow from the start of a full log takes what is kept in batches,
    /// none over the bound, and nothing is copied whole as it starts.
    #[tokio::test]
    async fn a_follow_from_a_full_log_takes_what_is_kept_in_batches() {
        let log = Log::new(Vec::new());
        let long = vec![b'x'; LONGEST];
        for _ in 0..KEPT_BYTES / LONGEST {
            log.write(Stream::Output, &long);
        }
        let kept = log.kept().len();
        let (mut following, now) = log.from(None);
        assert_eq!(
            now - following.at(),
            kept as u64,
            "it starts at the first kept"
        );
        let mut came = 0;
        while following.at() < now {
            let Followed::Lines(lines) = following.next().await else {
                panic!("no lines after {came}");
            };
            let bytes: usize = lines.iter().map(|line| line.line.len()).sum();
            assert!(bytes <= TAKEN_BYTES_AT_ONCE, "a batch of {bytes} bytes");
            came += lines.len();
        }
        assert_eq!(came, kept);
        let (tailed, now) = log.from(Some(3));
        assert_eq!(now - tailed.at(), 3, "a tail starts at its last lines");
    }

    /// A follow ends once the log is gone, as the machine's end drops it.
    #[tokio::test]
    async fn a_follow_ends_with_its_log() {
        let log = Log::new(Vec::new());
        let (_, mut following) = log.read(None);
        drop(log);
        assert!(matches!(following.next().await, Followed::Closed));
    }

    /// When one line written lets several go at once (a long line after many
    /// short ones), the first kept is still numbered right: a follower behind
    /// is told exactly how many it missed and goes on from the first kept.
    #[tokio::test]
    async fn a_follower_behind_lines_let_go_several_at_once_is_told_exactly() {
        let log = Log::new(Vec::new());
        let (_, mut following) = log.read(None);
        for number in 0..KEPT {
            log.write(Stream::Output, format!("{number:0>100}").as_bytes());
        }
        let long = vec![b'x'; LONGEST];
        for _ in 0..300 {
            log.write(Stream::Output, &long);
        }
        let kept = log.read(None).0;
        let written = (KEPT + 300) as u64;
        let Followed::LeftOut(missed) = following.next().await else {
            panic!("the follower is not told it missed lines");
        };
        assert_eq!(
            missed,
            written - kept.len() as u64,
            "exactly those no longer kept"
        );
        let Followed::Lines(lines) = following.next().await else {
            panic!("no lines after those missed");
        };
        assert_eq!(
            lines[0].line, kept[0].line,
            "it goes on from the first kept"
        );
    }
}

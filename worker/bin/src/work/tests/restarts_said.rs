//! What the worker writes of a machine's restarts of itself stays bounded.

use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Default)]
struct Kept(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Kept {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Kept {
    type Writer = Kept;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// A machine that restarts itself every 30 ms, looked at after each restart
/// or after several at once, is said restarted ten times, and then once a
/// minute with how many there were: 20,000 restarts over ten minutes write
/// nineteen lines, whatever the looks saw of them.
#[test]
fn a_machine_restarting_itself_hundreds_of_times_is_said_a_bounded_number_of_times() {
    let kept = Kept::default();
    let _logs = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .with_writer(kept.clone())
            .finish(),
    );
    let _not_alone = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let id = crate::names::MachineId::from("m");
    let mut restarts = virtax_program::restarts::Restarts::default();
    let mut now = std::time::Instant::now();
    let mut boots = 1_u64;
    let mut looked = 0;
    while boots < 20_000 {
        // A look finds one restart, or a few that came between two looks.
        let seen = 1 + looked % 3;
        looked += 1;
        now += Duration::from_millis(30) * u32::try_from(seen).unwrap();
        boots += seen;
        super::super::said_restarted(&id, boots, restarts.seen(now, seen));
    }
    let lines = String::from_utf8(kept.0.lock().unwrap().clone())
        .unwrap()
        .lines()
        .filter(|line| line.contains("the machine restarted itself"))
        .count();
    assert_eq!(lines, 10 + 9, "ten, then one line a minute over 600 s");
}

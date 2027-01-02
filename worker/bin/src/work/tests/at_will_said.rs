//! What the worker writes of what a machine does to its devices at will
//! stays bounded.

use std::sync::{Arc, Mutex};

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

/// A machine that sets a device so that it cannot run and then another, a
/// thousand times, each seen by a look, has it said a bounded number of
/// times, as is a block lost and had back again; another machine's count is
/// its own.
#[test]
fn a_machine_toggling_its_devices_a_thousand_times_writes_a_bounded_number_of_lines() {
    let kept = Kept::default();
    let _logs = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .with_writer(kept.clone())
            .finish(),
    );
    let _not_alone = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let id = crate::names::MachineId::from("toggling");
    let other = crate::names::MachineId::from("toggling-other");
    for turn in 0..1000 {
        let device = if turn % 2 == 0 { "eth0" } else { "data" };
        super::super::say_reset(&id, &[device.to_owned()]);
        super::super::say_lost(&id, &[device.to_owned()]);
    }
    super::super::say_reset(&other, &["eth0".to_owned()]);
    let logged = String::from_utf8(kept.0.lock().unwrap().clone()).unwrap();
    let count = |machine: &str, said: &str| {
        logged
            .lines()
            .filter(|line| line.contains(&format!("id={machine} ")) && line.contains(said))
            .count()
    };
    let most = virtax_program::restarts::EACH as usize + 1;
    for said in [
        "it needs a restart from inside",
        "cannot be had back from the storage server",
    ] {
        let lines = count("toggling", said);
        assert!(
            (1..=most).contains(&lines),
            "{said:?} written {lines} times for 1000"
        );
    }
    assert_eq!(count("toggling-other", "it needs a restart from inside"), 1);
}

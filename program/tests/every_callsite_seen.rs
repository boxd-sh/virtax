//! A capture of log lines made after `every_callsite_seen` takes a line whose
//! callsite another thread, with no capture, reached first.

use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct Kept(Arc<Mutex<Vec<String>>>);

impl tracing::Subscriber for Kept {
    fn register_callsite(
        &self,
        _: &'static tracing::Metadata<'static>,
    ) -> tracing::subscriber::Interest {
        tracing::subscriber::Interest::sometimes()
    }

    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        self.0
            .lock()
            .expect("the lines")
            .push(event.metadata().name().to_owned());
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

#[test]
fn a_capture_has_a_line_whose_callsite_another_thread_reached_first() {
    fn said() {
        tracing::error!(name: "first-elsewhere", "said where another thread came first");
    }
    virtax_program::testing::every_callsite_seen();
    let kept = Kept::default();
    let dispatch = tracing::Dispatch::new(kept.clone());
    std::thread::spawn(said).join().expect("the other thread");
    tracing::dispatcher::with_default(&dispatch, said);
    let lines = kept.0.lock().expect("the lines").clone();
    assert!(
        lines.iter().any(|line| line == "first-elsewhere"),
        "{lines:?}"
    );
}

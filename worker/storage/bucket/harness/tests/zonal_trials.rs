//! The zonal trials program, asked of the stand-in: every question answers
//! in lines, the token is in none of them, and nothing is left under the
//! prefix after, a run whose every call is refused included.

use std::io::Write;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use virtax_bucket::Wire;
use virtax_bucket::zonal::{Config, FixedToken, NoToken, Settings, Zonal, channel};
use virtax_bucket_harness::zonal_trials::{Asker, Log, QUESTIONS, Trials, run};
use virtax_bucket_store::zonal::Zonal as StandIn;

const SECRET: &str = "tok-5be1-not-to-be-written";

#[derive(Clone, Default)]
struct Lines(Arc<Mutex<Vec<u8>>>);

impl Write for Lines {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Lines {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap_or_else(PoisonError::into_inner)).into_owned()
    }
}

/// Runs `questions` against a stand-in that takes `taken`, with `SECRET`
/// as the token: the lines written, and what was left.
fn asked(taken: &str, questions: &[&str]) -> (String, Vec<String>) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    let stand_in = StandIn::new();
    stand_in.switch(|switches| {
        switches.token = Some(taken.to_owned());
        switches.redirect = true;
    });
    let at = runtime.block_on(stand_in.serve()).expect("served").0;
    let config = |bearer: Arc<dyn virtax_bucket::zonal::Bearer>| Config {
        bucket: String::from("bucket"),
        host: String::from("127.0.0.1"),
        port: at.port(),
        address: Some(at),
        wire: Wire::Plain,
        bearer,
        settings: Settings {
            try_for: Duration::from_secs(2),
            ..Settings::default()
        },
    };
    let zonal = Arc::new(
        Zonal::start(
            config(Arc::new(FixedToken(SECRET.to_owned()))),
            NonZeroUsize::MIN,
        )
        .expect("started"),
    );
    let channel = {
        let _entered = runtime.enter();
        channel(&config(Arc::new(NoToken))).expect("a connection")
    };
    let trials = Arc::new(Trials {
        bucket: String::from("bucket"),
        prefix: String::from("trials"),
        token: Some(SECRET.to_owned()),
        bearer: None,
        moving: Duration::from_secs(2),
        held: 20,
        holding: Duration::from_secs(1),
        questions: questions.iter().map(|q| (*q).to_owned()).collect(),
    });
    let lines = Lines::default();
    let log = Arc::new(Log::new(Box::new(lines.clone())));
    let asker = Arc::new(Asker::new(channel, &trials, log).expect("an asker"));
    let left = runtime.block_on(run(asker, zonal, trials));
    assert!(
        stand_in.keys().is_empty(),
        "the stand-in holds {:?}",
        stand_in.keys()
    );
    (lines.text(), left)
}

/// Every question answers, each answer a line with its time, through a
/// stand-in that redirects every new stream once, the redirects written as
/// answers and followed; the token is in no line; nothing is left.
#[test]
fn every_question_is_asked_of_the_stand_in_and_nothing_is_left() {
    let (text, left) = asked(SECRET, &QUESTIONS);
    assert!(left.is_empty(), "{left:?}");
    for question in QUESTIONS {
        assert!(
            text.contains(&format!(" {question} ")),
            "{question} asked:\n{text}"
        );
    }
    for said in [
        "q1 raw create redirected status=Aborted",
        "q1 raw create (redirected) answer resource",
        "q1 encoded open (redirected) answer resource",
        "q1 encoded read redirected status=Aborted",
        "BidiReadObjectRedirectedError[routing_token=Some(\"stand-in-route\")",
        "q1 absent read",
        "q2 summary moves ok=",
        "q3 at size 0 after a create",
        "q3 after a take-over",
        "q4 write answer persisted_size=2097152",
        "q5 write answer resource",
        "q6 round 1 append on the stream open across the move",
        "q6 round 5 open of the moved writing",
        "end nothing left under the prefix",
    ] {
        assert!(text.contains(said), "{said}:\n{text}");
    }
    assert!(!text.contains(SECRET), "the token written");
    assert!(
        text.lines().all(|line| line
            .trim_start()
            .split(' ')
            .next()
            .is_some_and(|at| at.parse::<f64>().is_ok())),
        "each line after its time"
    );
}

/// A token the store refuses: every call fails, each in its line with the
/// store's words, and the end still runs: it says each delete refused and
/// that, its listing refused too, what is left cannot be known.
#[test]
fn a_run_whose_every_call_is_refused_still_ends_by_cleaning_up() {
    let (text, left) = asked("another", &["q1", "q4"]);
    assert_eq!(
        left,
        vec![String::from("trials/q1-base"), String::from("trials/q4")]
    );
    assert!(text.contains("Unauthenticated"), "{text}");
    assert!(text.contains("delete trials/q4 refused"), "{text}");
    assert!(text.contains("may never have been made"), "{text}");
    assert!(text.contains(" end "), "{text}");
    assert!(!text.contains(SECRET), "the token written");
}

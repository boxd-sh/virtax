//! A worker answers its storage server's questions about a layer's places
//! from a view that has applied a report of this program of its own: what
//! the cluster agreed before the program started is in it then.

use super::*;

/// A worker's view is caught up only once a report of this program of its
/// own is agreed and applied there, and from then on at once.
#[tokio::test(flavor = "multi_thread")]
async fn a_worker_is_caught_up_once_a_report_of_its_own_is_agreed_and_at_once_after() {
    crate::probe_log();
    let pool = Pool::up(15).await;
    let writer = Arc::clone(&pool.workers[1]);
    if tokio::time::timeout(Duration::from_millis(300), writer.caught_up())
        .await
        .is_ok()
    {
        assert!(
            writer.agreed_reports().0 > 0,
            "caught up only once a report of its own is agreed"
        );
    }
    writer.register(Change::Local {
        kept: Vec::new(),
        agreed: writer.agreed_reports(),
    });
    tokio::time::timeout(PATIENCE, writer.caught_up())
        .await
        .expect("caught up once its report is agreed");
    let (incarnation, _) = writer.agreed_reports();
    assert!(incarnation > 0, "the view has a report of this program");
    tokio::time::timeout(Duration::from_millis(50), writer.caught_up())
        .await
        .expect("and at once after");
    pool.down().await;
}

fn ask_layer(question: u64, writing: bool) -> wire::Asked {
    wire::Asked {
        question,
        ask: Some(wire::asked::Ask::Layer(wire::AskLayer {
            layer: "mch_saved.0".into(),
            writing,
        })),
    }
}

/// A worker started with nothing to report answers a read of a layer (a
/// bring) at once, and a save's question only once a report of its own is
/// agreed: within that report's round, not after a wait of its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_started_worker_answers_a_read_at_once_and_a_saves_question_once_a_report_of_its_own_is_agreed()
 {
    crate::probe_log();
    let pool = Pool::up(16).await;
    let writer = Arc::clone(&pool.workers[1]);
    assert_eq!(
        writer.agreed_reports().0,
        0,
        "the worker has reported nothing yet"
    );
    tokio::time::timeout(
        Duration::from_millis(500),
        crate::link::answer_when_known(writer.as_ref(), ask_layer(1, false)),
    )
    .await
    .expect("a read is answered at once");
    let saving = {
        let writer = Arc::clone(&writer);
        tokio::spawn(async move {
            crate::link::answer_when_known(writer.as_ref(), ask_layer(2, true)).await
        })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !saving.is_finished(),
        "a save's question waits while no report of its own is agreed"
    );
    let reported = std::time::Instant::now();
    writer.register(Change::Local {
        kept: Vec::new(),
        agreed: writer.agreed_reports(),
    });
    tokio::time::timeout(PATIENCE, saving)
        .await
        .expect("the save's question is answered once the report is agreed")
        .expect("the task ends");
    println!(
        "a save's question answered {:?} after the worker's first report",
        reported.elapsed()
    );
    pool.down().await;
}

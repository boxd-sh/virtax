//! The link to the storage server never holds an order behind an answer that
//! is slow to make.

use std::sync::Arc;

use tokio_stream::StreamExt;
use virtax_storage::storage_link_server::{StorageLink, StorageLinkServer};

use super::*;
use crate::cluster::Local;
use crate::state::State;

/// A cluster whose view takes `slow` to make whenever the storage server is
/// answered from it.
struct SlowToAnswer {
    local: Local,
    slow: Duration,
    granted: Vec<(AnyLayer, crate::state::Placed)>,
}

impl Cluster for SlowToAnswer {
    fn node(&self) -> &NodeName {
        self.local.node()
    }

    fn state(&self) -> Arc<State> {
        std::thread::sleep(self.slow);
        self.local.state()
    }

    fn granted_to(&self, layer: &AnyLayer) -> Vec<crate::state::Placed> {
        self.granted
            .iter()
            .filter(|(to, _)| to == layer)
            .map(|(_, placed)| placed.clone())
            .collect()
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.local.changes()
    }

    fn position(&self) -> u64 {
        self.local.position()
    }

    fn register(&self, change: Change) {
        self.local.register(change);
    }

    async fn decide(&self, change: Change) -> Result<(), String> {
        self.local.decide(change).await
    }

    async fn grant(&self, layer: &AnyLayer) -> Result<crate::state::Placed, crate::state::Refused> {
        self.local.grant(layer).await
    }

    async fn usage(&self, usage: virtax_cluster::Usage) {
        self.local.usage(usage).await;
    }
}

/// A storage server that asks the worker about a volume the moment the
/// worker talks to it, and `more` times again, `apart` apart, and says when
/// each order and answer arrives.
struct Asking {
    arrived: mpsc::UnboundedSender<(&'static str, Instant)>,
    more: u64,
    apart: Duration,
}

#[tonic::async_trait]
impl StorageLink for Asking {
    async fn talk(
        &self,
        request: tonic::Request<tonic::Streaming<wire::TalkRequest>>,
    ) -> Result<tonic::Response<tonic::codegen::BoxStream<wire::TalkAnswer>>, tonic::Status> {
        let mut from_worker = request.into_inner();
        let (to_worker, for_worker) = mpsc::channel(8);
        to_worker
            .send(Ok(wire::TalkAnswer {
                said: Some(wire::talk_answer::Said::Asked(wire::Asked {
                    question: 1,
                    ask: Some(wire::asked::Ask::Volume(wire::AskVolume {
                        volume: "dsk_a".into(),
                    })),
                })),
            }))
            .await
            .expect("the worker listens");
        let arrived = self.arrived.clone();
        let _ = arrived.send(("asked", Instant::now()));
        let (more, apart) = (self.more, self.apart);
        let asking = to_worker.clone();
        tokio::spawn(async move {
            for question in 2..2 + more {
                tokio::time::sleep(apart).await;
                let asked = wire::TalkAnswer {
                    said: Some(wire::talk_answer::Said::Asked(wire::Asked {
                        question,
                        ask: Some(wire::asked::Ask::Volume(wire::AskVolume {
                            volume: "dsk_a".into(),
                        })),
                    })),
                };
                if asking.send(Ok(asked)).await.is_err() {
                    return;
                }
            }
        });
        tokio::spawn(async move {
            let _keep = to_worker;
            while let Some(Ok(said)) = from_worker.next().await {
                let what = match said.from_worker {
                    Some(wire::talk_request::FromWorker::Ordered(_)) => "ordered",
                    Some(wire::talk_request::FromWorker::Answered(_)) => "answered",
                    _ => continue,
                };
                let _ = arrived.send((what, Instant::now()));
            }
        });
        Ok(tonic::Response::new(Box::pin(ReceiverStream::new(
            for_worker,
        ))))
    }
}

fn serve(
    at: &std::path::Path,
    more: u64,
    apart: Duration,
) -> (
    mpsc::UnboundedReceiver<(&'static str, Instant)>,
    tokio_util::sync::CancellationToken,
) {
    let (arrived, arrivals) = mpsc::unbounded_channel();
    let stop = tokio_util::sync::CancellationToken::new();
    let (at, serving) = (at.to_owned(), stop.clone());
    tokio::spawn(async move {
        virtax_program::serve_unix(
            tonic::transport::Server::builder().add_service(StorageLinkServer::new(Asking {
                arrived,
                more,
                apart,
            })),
            &at,
            serving,
        )
        .await
    });
    (arrivals, stop)
}

fn slow_cluster(directory: &std::path::Path, slow: Duration) -> SlowToAnswer {
    SlowToAnswer {
        local: Local::open("worker-0".into(), directory.join("record.json"), || {
            State::new(64 << 20, Vec::new())
        })
        .unwrap(),
        slow,
        granted: Vec::new(),
    }
}

async fn next(
    arrivals: &mut mpsc::UnboundedReceiver<(&'static str, Instant)>,
) -> (&'static str, Instant) {
    tokio::time::timeout(Duration::from_secs(10), arrivals.recv())
        .await
        .expect("something arrives")
        .expect("the storage server runs")
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_goes_to_the_storage_server_at_once_while_an_answer_is_slow_to_make() {
    crate::probe_log();
    let directory = tempfile::tempdir().unwrap();
    let at = directory.path().join("storage.sock");
    let (mut arrivals, stop) = serve(&at, 0, Duration::ZERO);
    let link = Link::open(
        at,
        Arc::new(slow_cluster(directory.path(), Duration::from_secs(2))),
    );
    assert_eq!(next(&mut arrivals).await.0, "asked");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let ordered_at = Instant::now();
    link.order(Order::Warm(VolumeName::from("dsk_b")));
    let first = next(&mut arrivals).await;
    assert_eq!(
        first.0, "ordered",
        "the order arrives before the slow answer, not behind it"
    );
    assert!(
        first.1.duration_since(ordered_at) < Duration::from_millis(500),
        "the order took {:?} to arrive",
        first.1.duration_since(ordered_at)
    );
    assert_eq!(next(&mut arrivals).await.0, "answered");
    stop.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn orders_go_through_within_milliseconds_while_the_storage_server_asks_two_hundred_times_a_second()
 {
    crate::probe_log();
    const ASKS: u64 = 400;
    let directory = tempfile::tempdir().unwrap();
    let at = directory.path().join("storage.sock");
    let (mut arrivals, stop) = serve(&at, ASKS, Duration::from_millis(5));
    let link = Link::open(
        at,
        Arc::new(slow_cluster(directory.path(), Duration::from_millis(5))),
    );
    assert_eq!(next(&mut arrivals).await.0, "asked");
    let mut longest = Duration::ZERO;
    let mut answered = 0;
    for round in 0..100 {
        let ordered_at = Instant::now();
        link.order(Order::Warm(VolumeName::from(format!("dsk_{round}"))));
        loop {
            let (what, at) = next(&mut arrivals).await;
            match what {
                "ordered" => {
                    longest = longest.max(at.duration_since(ordered_at));
                    break;
                }
                _ => answered += 1,
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    println!(
        "virtax-try: 100 orders among {answered} answers to 200 asks a second: the longest took {longest:?} to arrive"
    );
    assert!(answered > 50, "the storage server was answered meanwhile");
    assert!(
        longest < Duration::from_millis(50),
        "an order took {longest:?} to reach the storage server"
    );
    stop.cancel();
}

#[tokio::test]
async fn a_layer_whose_only_trace_is_a_grant_of_this_worker_on_its_way_is_answered_with_it() {
    crate::probe_log();
    let directory = tempfile::tempdir().unwrap();
    let layer = MemoryLayerName::from("mch_a.18ed");
    let placed = crate::state::Placed {
        on: PoolVolumeName::from("storage-1"),
        at: 64 << 20,
        by: NodeName::from("worker-0"),
    };
    let cluster = SlowToAnswer {
        granted: vec![(AnyLayer::Memory(layer.clone()), placed.clone())],
        ..slow_cluster(directory.path(), Duration::ZERO)
    };
    let asked = |layer: &MemoryLayerName| wire::Asked {
        question: 3,
        ask: Some(wire::asked::Ask::Layer(wire::AskLayer {
            layer: layer.0.clone(),
            ..Default::default()
        })),
    };
    let answered = answer(&cluster, asked(&layer)).await;
    let Some(wire::answered::To::Layer(found)) = answered.to else {
        panic!("not answered with the layer: {:?}", answered.to);
    };
    assert_eq!(found.segments.len(), 1);
    assert_eq!(
        (found.segments[0].on.as_str(), found.segments[0].at),
        ("storage-1", 64 << 20)
    );
    let other = answer(&cluster, asked(&MemoryLayerName::from("mch_b.18ed"))).await;
    assert!(
        matches!(other.to, Some(wire::answered::To::MissingLayer(_))),
        "a layer with no trace at all is still missing: {:?}",
        other.to
    );
}

/// A cluster whose view has not yet applied a report of this worker's
/// program, as right after the worker started, until `caught` says it has.
struct Behind {
    local: Local,
    caught: watch::Receiver<bool>,
    held: watch::Receiver<Option<String>>,
}

impl Cluster for Behind {
    fn node(&self) -> &NodeName {
        self.local.node()
    }

    fn state(&self) -> Arc<State> {
        self.local.state()
    }

    fn granted_to(&self, _: &AnyLayer) -> Vec<crate::state::Placed> {
        Vec::new()
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.local.changes()
    }

    fn position(&self) -> u64 {
        self.local.position()
    }

    fn register(&self, change: Change) {
        self.local.register(change);
    }

    async fn decide(&self, change: Change) -> Result<(), String> {
        self.local.decide(change).await
    }

    async fn grant(&self, layer: &AnyLayer) -> Result<crate::state::Placed, crate::state::Refused> {
        self.local.grant(layer).await
    }

    async fn usage(&self, usage: virtax_cluster::Usage) {
        self.local.usage(usage).await;
    }

    fn held(&self) -> Option<String> {
        self.held.borrow().clone()
    }

    fn caught_up(&self) -> impl std::future::Future<Output = ()> + Send {
        let mut caught = self.caught.clone();
        async move {
            let _ = caught.wait_for(|caught| *caught).await;
        }
    }

    fn follows(&self) -> impl std::future::Future<Output = ()> + Send {
        let (mut caught, mut held) = (self.caught.clone(), self.held.clone());
        async move {
            loop {
                let _ = caught.wait_for(|caught| *caught).await;
                if held.borrow().is_none() {
                    return;
                }
                let _ = held.changed().await;
            }
        }
    }
}

type Behinds = (Behind, watch::Sender<bool>, watch::Sender<Option<String>>);

/// A worker's cluster behind, not caught up and not held, with a volume
/// `dsk_a`.
async fn behind(directory: &std::path::Path) -> Behinds {
    let local = Local::open("worker-0".into(), directory.join("record.json"), || {
        State::new(
            64 << 20,
            vec![crate::state::Stretch {
                on: PoolVolumeName::from("storage-1"),
                from: 0,
                to: 1 << 30,
            }],
        )
    })
    .unwrap();
    crate::control::answer(
        &local,
        crate::control::Request::Volume {
            volume: "dsk_a".into(),
            size: 64 << 20,
            over: Vec::new(),
        },
    )
    .await
    .unwrap();
    let (catch_up, caught) = watch::channel(false);
    let (hold, held) = watch::channel(None);
    (
        Behind {
            local,
            caught,
            held,
        },
        catch_up,
        hold,
    )
}

fn volume_asked(volume: &str) -> wire::Asked {
    wire::Asked {
        question: 9,
        ask: Some(wire::asked::Ask::Volume(wire::AskVolume {
            volume: volume.to_owned(),
        })),
    }
}

/// A storage server opening a volume, asked of a view that lacks the
/// segments an earlier run of this worker granted its live layer, is not
/// answered until the view has caught up, and then with those segments: it
/// never opens the layer fresh while the cluster has segments for it.
#[tokio::test]
async fn a_volume_is_answered_only_once_this_workers_view_has_caught_up_and_then_with_its_segments()
{
    crate::probe_log();
    let directory = tempfile::tempdir().unwrap();
    let (cluster, catch_up, _hold) = behind(directory.path()).await;
    let live = cluster.local.state().volumes[&VolumeName::from("dsk_a")]
        .live
        .clone()
        .expect("a new volume has a live layer");
    let answering = answer_when_known(&cluster, volume_asked("dsk_a"));
    tokio::pin!(answering);
    assert!(
        tokio::time::timeout(Duration::from_millis(300), &mut answering)
            .await
            .is_err(),
        "a volume is not answered from a view that has not caught up"
    );
    let placed = cluster
        .local
        .grant(&AnyLayer::Disk(live.clone()))
        .await
        .expect("a segment for the live layer");
    catch_up.send(true).unwrap();
    let answered = tokio::time::timeout(Duration::from_secs(5), answering)
        .await
        .expect("answered once the view caught up");
    let Some(wire::answered::To::Volume(volume)) = answered.to else {
        panic!("a volume's answer: {answered:?}");
    };
    assert!(
        volume
            .segments
            .iter()
            .any(|segment| segment.on == placed.on.0 && segment.at == placed.at),
        "the answer has the live layer's segment the view lacked before"
    );
}

/// A held worker, whose view lacks for good what the cluster agreed after it,
/// answers no volume's question, however caught up it was: the open waits
/// until the worker follows the cluster again.
#[tokio::test]
async fn a_held_worker_answers_no_volumes_question_until_it_follows_again() {
    crate::probe_log();
    let directory = tempfile::tempdir().unwrap();
    let (cluster, catch_up, hold) = behind(directory.path()).await;
    catch_up.send(true).unwrap();
    hold.send(Some(String::from(
        "a change of a kind its build does not know",
    )))
    .unwrap();
    let answering = answer_when_known(&cluster, volume_asked("dsk_a"));
    tokio::pin!(answering);
    assert!(
        tokio::time::timeout(Duration::from_millis(300), &mut answering)
            .await
            .is_err(),
        "a held worker answers no volume's question"
    );
    hold.send(None).unwrap();
    let answered = tokio::time::timeout(Duration::from_secs(5), answering)
        .await
        .expect("answered once the worker follows the cluster again");
    assert!(matches!(answered.to, Some(wire::answered::To::Volume(_))));
}

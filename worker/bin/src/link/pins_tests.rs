//! The worker keeps its storage server pinning what the cluster's state wants
//! pinned here, over a real link.

use std::sync::{Arc, Mutex};

use virtax_storage::storage_link_server::{StorageLink, StorageLinkServer};

use super::*;
use crate::cluster::Local;
use crate::state::{AnyLayer, State};

/// A storage server that keeps pins: it says so, says it keeps one layer
/// pinned that nobody wants any more, and keeps every pin order it is given.
struct KeepsPins {
    orders: Arc<Mutex<Vec<wire::ordered::Order>>>,
    stop: tokio_util::sync::CancellationToken,
    /// The disk layers it says it keeps pinned as the conversation starts.
    kept: Vec<&'static str>,
}

fn told(told: wire::told::Told) -> Result<wire::TalkAnswer, tonic::Status> {
    Ok(wire::TalkAnswer {
        said: Some(wire::talk_answer::Said::Told(wire::Told {
            told: Some(told),
        })),
    })
}

#[tonic::async_trait]
impl StorageLink for KeepsPins {
    async fn talk(
        &self,
        request: tonic::Request<tonic::Streaming<wire::TalkRequest>>,
    ) -> Result<tonic::Response<tonic::codegen::BoxStream<wire::TalkAnswer>>, tonic::Status> {
        let (to_worker, for_worker) = mpsc::channel(8);
        let kept = self.kept.iter().map(|layer| {
            told(wire::told::Told::Pinned(wire::TellPinned {
                of: Some(LocalLayer::Disk((*layer).into()).into()),
                whole: true,
                lacks: 0,
            }))
        });
        let sizes = told(wire::told::Told::Sizes(wire::TellSizes {
            keeps_pins: true,
            ..Default::default()
        }));
        for said in kept.chain(std::iter::once(sizes)) {
            to_worker.send(said).await.expect("the worker listens");
        }
        let mut from_worker = request.into_inner();
        let (orders, stop) = (self.orders.clone(), self.stop.clone());
        tokio::spawn(async move {
            let _keep = to_worker;
            loop {
                tokio::select! {
                    () = stop.cancelled() => return,
                    got = from_worker.message() => match got {
                        Ok(Some(wire::TalkRequest {
                            from_worker: Some(wire::talk_request::FromWorker::Ordered(ordered)),
                        })) => {
                            if let Some(order @ (wire::ordered::Order::Pin(_) | wire::ordered::Order::Unpin(_))) =
                                ordered.order
                            {
                                orders.lock().unwrap().push(order);
                            }
                        }
                        Ok(Some(_)) => {}
                        Ok(None) | Err(_) => return,
                    },
                }
            }
        });
        Ok(tonic::Response::new(Box::pin(ReceiverStream::new(
            for_worker,
        ))))
    }
}

/// The cluster as this worker sees it, whose record pins `wanted` to it;
/// its view is current once `current` says so, as a worker's view is once it
/// has applied a report of its own program.
struct Pinning {
    local: Arc<Local>,
    wanted: Arc<Mutex<BTreeSet<AnyLayer>>>,
    current: watch::Sender<bool>,
}

impl Cluster for Pinning {
    fn node(&self) -> &NodeName {
        self.local.node()
    }

    fn state(&self) -> Arc<State> {
        self.local.state()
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

    fn pinned_here(&self) -> BTreeSet<AnyLayer> {
        self.wanted.lock().unwrap().clone()
    }

    fn follows_now(&self) -> bool {
        *self.current.borrow()
    }

    async fn follows(&self) {
        let _ = self.current.subscribe().wait_for(|current| *current).await;
    }
}

fn disk(name: &str) -> wire::AnyLayer {
    LocalLayer::Disk(name.into()).into()
}

async fn ordered(
    orders: &Mutex<Vec<wire::ordered::Order>>,
    count: usize,
) -> Vec<wire::ordered::Order> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let now = orders.lock().unwrap().clone();
            if now.len() >= count {
                return now;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "{count} pin orders never came: {:?}",
            orders.lock().unwrap()
        )
    })
}

/// The storage server is told to pin what is wanted, a point's state among
/// it, to unpin what it keeps pinned and nobody wants, and, once nothing is
/// wanted any more, to unpin all of it.
#[tokio::test(flavor = "multi_thread")]
async fn the_storage_server_pins_what_is_wanted_here_and_unpins_what_is_not() {
    let directory = tempfile::tempdir().unwrap();
    let at = directory.path().join("storage.sock");
    let stop = tokio_util::sync::CancellationToken::new();
    let orders = Arc::new(Mutex::new(Vec::new()));
    let server = KeepsPins {
        orders: orders.clone(),
        stop: stop.clone(),
        kept: vec!["gone"],
    };
    let (serving_at, serving) = (at.clone(), stop.clone());
    tokio::spawn(async move {
        virtax_program::serve_unix(
            tonic::transport::Server::builder().add_service(StorageLinkServer::new(server)),
            &serving_at,
            serving,
        )
        .await
    });
    let local = Arc::new(
        Local::open(
            "worker-0".into(),
            directory.path().join("record.json"),
            || State::new(64 << 20, Vec::new()),
        )
        .unwrap(),
    );
    let link = Arc::new(Link::open(at, local.clone()));
    let wanted = Arc::new(Mutex::new(BTreeSet::from([
        AnyLayer::Disk("image".into()),
        AnyLayer::State("p".into()),
    ])));
    let keeping = {
        let pinning = Pinning {
            local: local.clone(),
            wanted: wanted.clone(),
            current: watch::channel(true).0,
        };
        let (link, stop) = (link.clone(), stop.clone());
        tokio::spawn(async move {
            crate::pinned::keep(&pinning, &link, stop).await;
        })
    };
    let first = ordered(&orders, 2).await;
    assert!(
        first.contains(&wire::ordered::Order::Pin(wire::OrderPin {
            layers: vec![disk("image")],
            states: vec!["p".into()],
        })),
        "{first:?}"
    );
    assert!(
        first.contains(&wire::ordered::Order::Unpin(wire::OrderUnpin {
            layers: vec![disk("gone")],
            states: Vec::new(),
        })),
        "{first:?}"
    );
    wanted.lock().unwrap().clear();
    local.change(|state| state.counter += 1).unwrap();
    let all = ordered(&orders, 3).await;
    assert_eq!(
        all[2],
        wire::ordered::Order::Unpin(wire::OrderUnpin {
            layers: vec![disk("image")],
            states: vec!["p".into()],
        })
    );
    stop.cancel();
    keeping.await.unwrap();
}

/// A worker's program started again while its storage server ran on, which
/// kept its pins (image, still pinned; gone, unpinned while the program was
/// down): its view names no pins until it has caught up, and it unpins
/// nothing from it; once caught up it pins what is pinned to it and unpins
/// only what really went.
#[tokio::test(flavor = "multi_thread")]
async fn a_worker_started_again_unpins_nothing_before_its_view_is_current() {
    let directory = tempfile::tempdir().unwrap();
    let at = directory.path().join("storage.sock");
    let stop = tokio_util::sync::CancellationToken::new();
    let orders = Arc::new(Mutex::new(Vec::new()));
    let server = KeepsPins {
        orders: orders.clone(),
        stop: stop.clone(),
        kept: vec!["image", "gone"],
    };
    let (serving_at, serving) = (at.clone(), stop.clone());
    tokio::spawn(async move {
        virtax_program::serve_unix(
            tonic::transport::Server::builder().add_service(StorageLinkServer::new(server)),
            &serving_at,
            serving,
        )
        .await
    });
    let local = Arc::new(
        Local::open(
            "worker-0".into(),
            directory.path().join("record.json"),
            || State::new(64 << 20, Vec::new()),
        )
        .unwrap(),
    );
    let link = Arc::new(Link::open(at, local.clone()));
    let wanted = Arc::new(Mutex::new(BTreeSet::new()));
    let (current, _) = watch::channel(false);
    let pinning = Arc::new(Pinning {
        local: local.clone(),
        wanted: wanted.clone(),
        current,
    });
    let keeping = {
        let (pinning, link, stop) = (pinning.clone(), link.clone(), stop.clone());
        tokio::spawn(async move {
            crate::pinned::keep(&*pinning, &link, stop).await;
        })
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        while !link
            .heard
            .read(|heard| heard.keeps_pins && heard.pinned.len() == 2)
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the storage server says what it kept");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        orders.lock().unwrap().is_empty(),
        "nothing is ordered from a view that names no pins and is not current: {:?}",
        orders.lock().unwrap()
    );
    *wanted.lock().unwrap() = BTreeSet::from([AnyLayer::Disk("image".into())]);
    pinning.current.send_replace(true);
    let all = ordered(&orders, 2).await;
    assert!(
        all.contains(&wire::ordered::Order::Pin(wire::OrderPin {
            layers: vec![disk("image")],
            states: Vec::new(),
        })),
        "what is pinned to it is ordered pinned again: {all:?}"
    );
    assert!(
        all.contains(&wire::ordered::Order::Unpin(wire::OrderUnpin {
            layers: vec![disk("gone")],
            states: Vec::new(),
        })),
        "what really went is unpinned once the view is current: {all:?}"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !orders.lock().unwrap().iter().any(|order| matches!(
            order,
            wire::ordered::Order::Unpin(unpin) if unpin.layers.contains(&disk("image"))
        )),
        "what is pinned is never unpinned: {:?}",
        orders.lock().unwrap()
    );
    stop.cancel();
    keeping.await.unwrap();
}

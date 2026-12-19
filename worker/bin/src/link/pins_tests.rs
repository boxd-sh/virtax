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
        for said in [
            told(wire::told::Told::Pinned(wire::TellPinned {
                of: Some(LocalLayer::Disk("gone".into()).into()),
                whole: true,
                lacks: 0,
            })),
            told(wire::told::Told::Sizes(wire::TellSizes {
                keeps_pins: true,
                ..Default::default()
            })),
        ] {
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

/// The cluster as this worker sees it, whose record pins `wanted` to it.
struct Pinning {
    local: Arc<Local>,
    wanted: Arc<Mutex<BTreeSet<AnyLayer>>>,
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

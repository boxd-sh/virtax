use super::super::straight::{self, Next, Piece, Run};
use super::handover::Peered;
use super::*;
use crate::memory::PagesOut;

#[test]
fn the_rounds_end_by_boxds_rule() {
    let still = Duration::from_millis(50);
    let fixed = Duration::from_millis(30);
    assert_eq!(
        straight::next(0, 0, None, 1e9, still, fixed, 30),
        Next::Switch("nothing written")
    );
    assert_eq!(
        straight::next(1, 10 << 20, Some(1 << 30), 1e9, still, fixed, 30),
        Next::Switch("converged"),
        "10 MiB at 1 GB/s takes 10 ms, within the 20 ms the switch leaves"
    );
    assert_eq!(
        straight::next(1, 100 << 20, Some(1 << 30), 1e9, still, fixed, 30),
        Next::Round,
        "100 MiB at 1 GB/s takes 100 ms: another round"
    );
    assert_eq!(
        straight::next(29, 100 << 20, None, 1e9, still, fixed, 30),
        Next::Switch("most rounds")
    );
    assert_eq!(
        straight::next(3, 95 << 20, Some(100 << 20), 1e9, still, fixed, 30),
        Next::Switch("not converging"),
        "from round 3, a round that shrank what is left by less than a tenth"
    );
    assert_eq!(
        straight::next(2, 95 << 20, Some(100 << 20), 1e9, still, fixed, 30),
        Next::Round,
        "before round 3 a round that shrank little is followed by another"
    );
}

#[test]
fn runs_are_merged_and_cut_into_units_of_at_most_two_mebibytes() {
    let units = straight::units(&[
        Run {
            at: 8 << 20,
            len: 4096,
        },
        Run {
            at: 0,
            len: 5 << 20,
        },
        Run {
            at: 5 << 20,
            len: 4096,
        },
        Run {
            at: 9 << 20,
            len: 0,
        },
    ]);
    assert_eq!(
        units,
        vec![
            Run {
                at: 0,
                len: 2 << 20
            },
            Run {
                at: 2 << 20,
                len: 2 << 20
            },
            Run {
                at: 4 << 20,
                len: (1 << 20) + 4096
            },
            Run {
                at: 8 << 20,
                len: 4096
            },
        ]
    );
}

#[test]
fn pages_that_are_all_zeros_are_only_named() {
    let mut bytes = vec![0u8; 4 * 4096];
    bytes[4096] = 1;
    bytes[2 * 4096 + 7] = 2;
    let pieces = straight::pieces(1 << 20, &bytes);
    assert_eq!(pieces.len(), 3);
    assert_eq!(
        pieces[0],
        Piece::Zeros {
            at: 1 << 20,
            len: 4096
        }
    );
    assert!(
        matches!(&pieces[1], Piece::Data { at, data } if *at == (1 << 20) + 4096 && data.len() == 2 * 4096)
    );
    assert_eq!(
        pieces[2],
        Piece::Zeros {
            at: (1 << 20) + 3 * 4096,
            len: 4096
        }
    );
}

#[tokio::test]
async fn a_moving_machines_first_round_names_it_the_round_and_the_layer_its_pages_stand_for() {
    let directory = tempfile::tempdir().unwrap();
    let local = Arc::new(
        Local::open(
            "worker-0".into(),
            directory.path().join("record.json"),
            || {
                State::new(
                    64 * MIB,
                    vec![Stretch {
                        on: "pool".into(),
                        from: 0,
                        to: 1 << 30,
                    }],
                )
            },
        )
        .unwrap(),
    );
    let stop = CancellationToken::new();
    let link_at = directory.path().join("link.sock");
    let serving = {
        let (at, stop, storage) = (
            link_at.clone(),
            stop.clone(),
            FakeStorage {
                cluster: local.clone(),
                kept: Arc::default(),
                here: Arc::default(),
                lives: Arc::default(),
            },
        );
        tokio::spawn(async move {
            virtax_program::serve_unix(
                tonic::transport::Server::builder().add_service(StorageLinkServer::new(storage)),
                &at,
                stop,
            )
            .await
        })
    };
    let peer_at = directory.path().join("worker-1.sock");
    let sent: Arc<Mutex<Vec<crate::proto::PageChunk>>> = Arc::default();
    let pages = sent.clone();
    let (peers, mut asked) = crate::peers::peers();
    let peer_serving = {
        let (at, stop) = (peer_at.clone(), stop.clone());
        tokio::spawn(async move {
            virtax_program::serve_unix(
                tonic::transport::Server::builder().add_service(
                    crate::proto::workers_server::WorkersServer::new(super::TakesPages(
                        peers, pages,
                    )),
                ),
                &at,
                stop,
            )
            .await
        })
    };
    let comings = Arc::new(Mutex::new(Vec::<crate::proto::Coming>::new()));
    let answering = {
        let comings = comings.clone();
        tokio::spawn(async move {
            while let Some(asking) = asked.recv().await {
                if let crate::peers::Asked::Bring(coming) = asking.asked {
                    comings.lock().unwrap().push(coming);
                }
                let _ = asking.answer.send(Ok(()));
            }
        })
    };
    let processes = Arc::new(FakeProcesses::default());
    let memory = FakeMemory::default();
    memory.0.lock().unwrap().written = vec![512 << 20, 1 << 20];
    let sockets = Sockets::default();
    want(
        &local,
        Want::Volume {
            volume: "m.root".into(),
            size: 64 * MIB,
            over: Vec::new(),
        },
    )
    .await;
    want(
        &local,
        Want::Create {
            machine: "m".into(),
            shape: Shape {
                cpus: 1,
                memory: 64 * MIB,
                boot: "root".into(),
                nets: Vec::new(),
            },
            boot: Boot::Kernel {
                kernel: "/kernel".into(),
                command_line: String::new(),
                assets: None,
            },
            disks: vec![Disk {
                name: "root".into(),
                volume: "m.root".into(),
            }],
        },
    )
    .await;
    let worker = Worker::new(Parts {
        cluster: Arc::new(Peered {
            local: local.clone(),
            peer: peer_at,
        }),
        link: Link::open(link_at, local.clone()),
        memory: Arc::new(memory.clone()),
        processes: processes.clone(),
        paths: Paths {
            vmm: "virtax-vmm".into(),
            vmms: directory.path().join("vmm"),
            blocks: directory.path().join("blocks.sock"),
            held: directory.path().join("held.json"),
            taps: "vx".into(),
        },
        spare: 1,
        sockets: sockets.clone(),
        maker: None,
        network: None,
        nets: nets(),
    })
    .unwrap();
    let working = tokio::spawn(worker.work(stop.clone()));
    want(&local, phase_of("m", Phase::Running)).await;

    local
        .change(|state| {
            if let Some(m) = state.machines.get_mut(&MachineId::from("m")) {
                m.moving = Some("worker-1".into());
            }
        })
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while local.state().machines[&MachineId::from("m")].on != Some("worker-1".into()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the machine is handed over to worker-1");

    let sent = sent.lock().unwrap().clone();
    let first = sent
        .iter()
        .find(|chunk| !chunk.machine.is_empty())
        .expect("a round of the machine's memory went straight to worker-1");
    assert_eq!(first.machine, "m");
    assert_eq!(first.round, 0, "the first round sent is round 0");
    assert!(
        sent.iter()
            .any(|chunk| chunk.round == u32::MAX && chunk.machine == "m"),
        "the switch sends the last of the machine straight, its state first"
    );
    let state = local.state();
    let point = state.machines[&MachineId::from("m")]
        .from
        .clone()
        .expect("the machine is carried on from its own point");
    let layers: Vec<String> = state.points[&point]
        .taken
        .clone()
        .expect("the point was taken")
        .memory
        .iter()
        .flat_map(|region| region.layers.iter().map(|layer| layer.0.clone()))
        .collect();
    assert!(
        !first.over.is_empty()
            && first
                .over
                .split(',')
                .all(|over| layers.contains(&over.to_owned())),
        "round 0 names the frozen layers its pages stand for, which are in the machine's point: {} in {layers:?}",
        first.over
    );

    stop.cancel();
    working.await.unwrap().unwrap();
    let _ = serving.await;
    let _ = peer_serving.await;
    answering.abort();
}

/// A host module that can read regions: each region's pages hold their own
/// offset's low byte, and its first page is all zeros.
struct Readable;

impl Memory for Readable {
    fn create(&self, _: u64, _: &[MemoryLayerName], _: &MemoryLayerName) -> anyhow::Result<Made> {
        unimplemented!()
    }
    fn map(&self, _: &RegionName, _: &str, _: u64) -> anyhow::Result<()> {
        unimplemented!()
    }
    fn freeze(&self, _: &RegionName, _: &MemoryLayerName) -> anyhow::Result<Made> {
        unimplemented!()
    }
    fn merge(
        &self,
        _: &RegionName,
        _: &[MemoryLayerName],
        _: &MemoryLayerName,
    ) -> anyhow::Result<Made> {
        unimplemented!()
    }
    fn receive(&self, _: &MemoryLayerName, _: u64) -> anyhow::Result<crate::memory::Received> {
        unimplemented!()
    }
    fn remove(&self, _: &RegionName) -> anyhow::Result<crate::memory::Outcome> {
        unimplemented!()
    }
    fn forget(&self, _: &MemoryLayerName) -> anyhow::Result<crate::memory::Outcome> {
        unimplemented!()
    }
    fn held(&self, _: &MemoryLayerName) -> anyhow::Result<u64> {
        unimplemented!()
    }
    fn write(&self, _: &str, _: u64, _: &[u8]) -> anyhow::Result<()> {
        unimplemented!()
    }
    fn zero(&self, _: &str, _: u64, _: u64) -> anyhow::Result<()> {
        unimplemented!()
    }
    fn unmap(&self, _: &str) {}
    fn read(
        &self,
        _: &RegionName,
        from: u64,
        into: &mut [u8],
    ) -> anyhow::Result<Option<Vec<(u64, u64)>>> {
        let mut zeros = Vec::new();
        for (index, byte) in into.iter_mut().enumerate() {
            *byte = 0xee;
            let at = from + index as u64;
            if at >= 4096 {
                *byte = (at & 0xff) as u8 | 1;
            }
        }
        if from < 4096 {
            zeros.push((from, 4096 - from));
        }
        Ok(Some(zeros))
    }
}

#[test]
fn pages_read_region_by_region_are_zeros_where_the_module_says_and_cross_regions() {
    let reader = straight::ByRegion {
        memory: Arc::new(Readable),
        regions: vec![
            (RegionName::from("low"), 0, 8192),
            (RegionName::from("high"), 1 << 20, 8192),
        ],
    };
    let mut page = vec![0u8; 4096];
    reader.read(0, &mut page).unwrap();
    assert!(
        page.iter().all(|byte| *byte == 0),
        "a run the module calls zeros is zeros"
    );
    let mut more = vec![0u8; 4096];
    reader.read(4096, &mut more).unwrap();
    assert_eq!(more[0], 1, "a page the module reads is as it reads it");
    assert!(
        reader.read(8192, &mut more).is_err(),
        "no region holds what lies between the regions"
    );
    let timed = straight::Timed::new(Arc::new(reader));
    timed.read(1 << 20, &mut page).unwrap();
    assert!(
        page.iter().all(|byte| *byte == 0),
        "the second region's first page is zeros too"
    );
    assert!(
        timed.taken() > Duration::ZERO,
        "a timed read says how long it took"
    );
    assert_eq!(
        timed.taken(),
        Duration::ZERO,
        "and starts again from nothing"
    );
}

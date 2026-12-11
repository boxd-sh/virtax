use super::*;

fn chunk(round: u32, at: u64, data: Vec<u8>, zeros: u64) -> crate::proto::PageChunk {
    crate::proto::PageChunk {
        machine: "m".into(),
        round,
        at,
        data: data.into(),
        zeros,
        over: String::new(),
        runs: Vec::new(),
        attempt: String::new(),
        again: 0,
    }
}

/// The worker a machine moves from reads its pages as the machine sees them,
/// freezing nothing: round 0 names no layer, its pages are every page of the
/// machine's own live layer, and later rounds send what was written since.
/// The machine runs here on the layers under that one, brought from the pool,
/// with every page as it was last sent, and nothing else of it is brought or
/// fetched.
#[tokio::test]
async fn a_machine_whose_rounds_froze_nothing_runs_on_its_pages_as_last_sent() {
    crate::probe_log();
    let mut coming = coming_built(Some(vmm::AsBuilt {
        memory: 64 * MIB,
        room_cpus: 1,
        room_memory: 64 * MIB,
        queues: 1,
        present: vec![0],
        ..Default::default()
    }))
    .await;
    coming
        .memory
        .0
        .lock()
        .unwrap()
        .layers
        .insert(MemoryLayerName::from("m.f1"));
    coming
        .local
        .change(|state| {
            if let Some(m) = state.machines.get_mut(&MachineId::from("m")) {
                m.regions = vec![Region {
                    at: 0,
                    size: 64 * MIB,
                    layers: vec!["m.base".into(), "m.f1".into(), "m.own".into()],
                }];
            }
        })
        .unwrap();
    coming
        .client
        .pages(tokio_stream::iter(vec![
            chunk(0, 0, vec![0xab; 4096], 0),
            chunk(0, 8192, Vec::new(), 4096),
        ]))
        .await
        .expect("round 0 is held");
    coming
        .client
        .pages(tokio_stream::iter(vec![chunk(1, 0, vec![0xee; 4096], 0)]))
        .await
        .expect("round 1 is held");
    coming
        .client
        .last(tokio_stream::iter(last(&[9, 9], 4096, 0xcd)))
        .await
        .expect("the last is taken");
    coming.agreed(Phase::Running);
    coming
        .client
        .run(crate::proto::RunRequest {
            machine: "m".into(),
            at: 1,
            ..Default::default()
        })
        .await
        .expect("it runs");
    {
        let module = coming.memory.0.lock().unwrap();
        let chains: Vec<&Vec<MemoryLayerName>> =
            module.regions.values().map(|(under, _)| under).collect();
        assert_eq!(
            chains,
            vec![&vec![
                MemoryLayerName::from("m.base"),
                MemoryLayerName::from("m.f1")
            ]],
            "it runs over the layers under its own, as where it ran"
        );
        for (at, page) in [
            (0, vec![0xee; 4096]),
            (4096, vec![0xcd; 4096]),
            (8192, vec![0; 4096]),
        ] {
            assert_eq!(
                module.pages.get(&("virtax-m".to_owned(), at)),
                Some(&page),
                "the page at {at} is as it was last sent"
            );
        }
    }
    {
        let here = coming.here.lock().unwrap();
        assert!(here.fetches.is_empty(), "{:?}", here.fetches);
        assert!(here.brings.is_empty(), "{:?}", here.brings);
    }
    assert!(coming.processes.taken_states().is_empty(), "no vmm took it");
    coming.end().await;
}

/// The worker a machine moves from froze a layer for round 0 and names it,
/// and the cluster already shows it under the machine's own: that layer is
/// in no pool yet, so this worker makes the machine's region without it,
/// at once, and builds its vmm ahead; the machine runs restored on its pages
/// as sent, and the layer is never brought.
#[tokio::test]
async fn a_round_0_layer_the_regions_name_is_not_waited_for_and_the_machine_is_restored() {
    crate::probe_log();
    let mut coming = coming_built(Some(vmm::AsBuilt {
        memory: 64 * MIB,
        room_cpus: 1,
        room_memory: 64 * MIB,
        queues: 1,
        present: vec![0],
        ..Default::default()
    }))
    .await;
    coming
        .local
        .change(|state| {
            if let Some(m) = state.machines.get_mut(&MachineId::from("m")) {
                m.regions = vec![Region {
                    at: 0,
                    size: 64 * MIB,
                    layers: vec!["m.base".into(), "m.l0".into(), "m.own".into()],
                }];
            }
        })
        .unwrap();
    let started = std::time::Instant::now();
    coming
        .client
        .pages(tokio_stream::iter(vec![crate::proto::PageChunk {
            over: String::from("m.l0"),
            ..chunk(0, 0, vec![0xab; 4096], 0)
        }]))
        .await
        .expect("round 0 is held");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "round 0 does not wait for its own frozen layer: {:?}",
        started.elapsed()
    );
    coming
        .client
        .last(tokio_stream::iter(last(&[9, 9], 4096, 0xcd)))
        .await
        .expect("the last is taken");
    coming.agreed(Phase::Running);
    coming
        .client
        .run(crate::proto::RunRequest {
            machine: "m".into(),
            at: 1,
            ..Default::default()
        })
        .await
        .expect("it runs");
    {
        let module = coming.memory.0.lock().unwrap();
        let chains: Vec<&Vec<MemoryLayerName>> =
            module.regions.values().map(|(under, _)| under).collect();
        assert_eq!(chains, vec![&vec![MemoryLayerName::from("m.base")]]);
        assert_eq!(
            module.pages.get(&("virtax-m".to_owned(), 0)),
            Some(&vec![0xab; 4096])
        );
        assert_eq!(
            module.pages.get(&("virtax-m".to_owned(), 4096)),
            Some(&vec![0xcd; 4096])
        );
    }
    let brings = coming.here.lock().unwrap().brings.clone();
    assert!(!brings.contains(&"m.l0".to_owned()), "{brings:?}");
    assert!(
        coming.processes.taken_states().is_empty(),
        "restored, not taken"
    );
    coming.end().await;
}

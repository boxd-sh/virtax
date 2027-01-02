use super::*;

const SIZE: u64 = 32 * MIB;

/// Volume `name` with `frozen` frozen layers (`{name}-0` written, the others
/// empty, as an idle machine's hibernations leave them) and a live one,
/// made on `engine` and dropped from it, as a hibernation drops it: a warm
/// then opens every frozen layer from the pool.
fn dropped_chain(place: &Place, engine: &Engine, name: &str, frozen: usize) {
    let volume = VolumeName::from(name);
    let names: Vec<String> = (0..=frozen).map(|at| format!("{name}-{at}")).collect();
    place
        .record
        .put(name, SIZE, &[], Some(&names[0]), Some("worker-0"));
    let disk = engine.warm(&volume).expect("a warm");
    disk.write(0, &pattern(frozen as u64, 4096))
        .expect("a write");
    disk.flush().expect("a flush");
    drop(disk);
    for at in 0..frozen {
        engine
            .freeze(&volume, LayerName::from(names[at + 1].as_str()))
            .expect("a freeze");
        settle(engine);
        let done: Vec<&str> = names[..=at].iter().map(String::as_str).collect();
        place
            .record
            .put(name, SIZE, &done, Some(&names[at + 1]), Some("worker-0"));
    }
    engine.drop_volume(&volume).expect("a drop");
}

fn reads_its_first_block(disk: &Disk, frozen: usize) {
    let mut first = vec![0u8; 4096];
    disk.read(0, &mut first).expect("a read");
    assert_eq!(
        first,
        pattern(frozen as u64, 4096),
        "the chain reads as it was written"
    );
}

/// A warm of a chain with a layer this engine has open already (another
/// volume's chain shares it), a layer with a stray place held for it, and a
/// layer the pool has nothing of: what it tells and keeps, and how it fails,
/// read ahead or not. The layer the pool lacks is in the second chunk, so
/// it fails after a whole chunk is opened.
fn warm_of_a_mixed_chain(read_ahead: usize) -> (Vec<Told>, String, bool, Vec<LayerName>) {
    let place = Place::small();
    let engine = place.worker("worker-0");
    engine.read_ahead_at_most(read_ahead);
    dropped_chain(&place, &engine, "v", 20);
    place
        .record
        .put("w", SIZE, &["v-0"], Some("w-0"), Some("worker-0"));
    engine
        .warm(&VolumeName::from("w"))
        .expect("the other volume warm");
    {
        let mut state = place.record.state.lock().expect("record");
        let free = state
            .segments
            .iter_mut()
            .rev()
            .find(|segment| segment.usage == Use::Free)
            .expect("a free segment");
        free.usage = Use::Held {
            by: NodeName::from("worker-0"),
            layer: AnyLayer::Disk(LayerName::from("v-2")),
        };
        let missing = AnyLayer::Disk(LayerName::from("v-18"));
        state
            .segments
            .retain(|segment| segment.layer() != Some(&missing));
    }
    let since = place.record.told().len();
    let warmed = engine.warm(&VolumeName::from("v"));
    let failed = match &warmed {
        Ok(_) => String::from("warm"),
        Err(error) => error.to_string(),
    };
    let told = place.record.told()[since..].to_vec();
    (
        told,
        failed,
        engine.disk(&VolumeName::from("v")).is_some(),
        engine.known_layers(),
    )
}

/// Reading a chain's layers ahead of opening them changes nothing a warm
/// tells, keeps or fails with: a layer open here already, a stray given
/// back, and a layer that cannot be opened, as each layer at its turn.
#[test]
fn a_warm_read_ahead_tells_keeps_and_fails_as_one_read_at_each_turn() {
    let at_each_turn = warm_of_a_mixed_chain(0);
    let read_ahead = warm_of_a_mixed_chain(16);
    assert_ne!(
        at_each_turn.1, "warm",
        "the layer the pool lacks fails the warm"
    );
    assert!(
        at_each_turn
            .0
            .iter()
            .any(|told| matches!(told, Told::GivenBack { .. })),
        "the stray is given back: {:?}",
        at_each_turn.0
    );
    assert!(
        at_each_turn.3.contains(&LayerName::from("v-15")),
        "the first chunk is opened before the failure: {:?}",
        at_each_turn.3
    );
    assert_eq!(read_ahead, at_each_turn);
}

/// A warm of a long chain holds one chunk of layers read ahead at a time:
/// all 16 of the first, and each later chunk its own, given back between.
#[test]
fn a_long_chain_is_read_ahead_a_chunk_at_a_time() {
    let place = Place::small();
    let engine = place.worker("worker-0");
    dropped_chain(&place, &engine, "v", 40);
    let disk = engine.warm(&VolumeName::from("v")).expect("a warm");
    reads_its_first_block(&disk, 40);
    assert_eq!(
        engine.read_ahead_held_most_and_given(),
        (16, 40),
        "the most held at once, and the leaves given over the three chunks"
    );
}

/// Many warms at once share the engine's read-ahead: together they never hold
/// more than its limit, and each reads as it was written.
#[test]
fn warms_at_once_never_read_ahead_more_than_the_engine_gives_leave_to() {
    const WARMS: usize = 6;
    // Six chains of 21 layers, each holding its segment: a pool that holds
    // them above the reserve it keeps for what is new.
    let place = Place::new(1024 * MIB, 4 * MIB, 2 * MIB);
    let engine = place.worker("worker-0");
    engine.read_ahead_at_most(8);
    let names: Vec<String> = (0..WARMS).map(|at| format!("d{at}")).collect();
    for name in &names {
        dropped_chain(&place, &engine, name, 20);
    }
    thread::scope(|scope| {
        for name in &names {
            let engine = &engine;
            scope.spawn(move || {
                let disk = engine
                    .warm(&VolumeName::from(name.as_str()))
                    .expect("a warm");
                reads_its_first_block(&disk, 20);
            });
        }
    });
    let (held, _) = engine.read_ahead_held_most_and_given();
    assert!(
        (1..=8).contains(&held),
        "{held} layers held read ahead at once"
    );
}

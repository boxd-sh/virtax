//! What a kept state of the cluster holds, and what this worker's view of it
//! costs to make: decoding it, cloning it and building the view from it. A
//! measurement run by hand against a copy of a state, on the host that keeps
//! it: `VIRTAX_STATE_BLOB=<the kept row's state> <test binary>
//! real::view_size --ignored --nocapture`.

use std::time::{Duration, Instant};

use prost::Message as _;

use super::*;

fn each<T: prost::Message>(items: &[T]) -> (usize, usize) {
    (items.len(), items.iter().map(prost::Message::encoded_len).sum())
}

fn table<K: virtax_cluster::state::Kind>(rows: &virtax_cluster::state::Table<K>) -> (usize, usize) {
    (
        rows.len(),
        rows.in_order().map(prost::Message::encoded_len).sum(),
    )
}

fn timed<T>(times: u32, mut work: impl FnMut() -> T) -> Duration {
    let started = Instant::now();
    for _ in 0..times {
        std::hint::black_box(work());
    }
    started.elapsed() / times
}

#[test]
#[ignore = "a measurement, run by hand against a copy of a kept state"]
fn a_kept_state_what_it_holds_and_what_its_view_costs() {
    let Ok(path) = std::env::var("VIRTAX_STATE_BLOB") else {
        println!("virtax-try: VIRTAX_STATE_BLOB names no state");
        return;
    };
    let bytes = std::fs::read(path).expect("the state is read");
    let decode = timed(10, || virtax_cluster::state::State::decode(&bytes).expect("a state"));
    let state = virtax_cluster::state::State::decode(&bytes).expect("a state");
    println!("virtax-try: state {} bytes encoded", bytes.len());
    for (what, (count, size)) in [
        (
            "members",
            table(state.table::<virtax_cluster::state::Members>()),
        ),
        ("machines", each(&state.machines)),
        ("disks", each(&state.disks)),
        ("points", each(&state.points)),
        ("volumes", each(&state.volumes)),
        ("segments", each(&state.segments)),
        ("layers", each(&state.layers)),
        ("taken", each(&state.taken)),
        ("regions", each(&state.regions)),
        ("making", table(state.table::<virtax_cluster::state::Makings>())),
        ("images", table(state.table::<virtax_cluster::state::Images>())),
        ("sessions", each(&state.sessions)),
        ("reported", table(state.table::<virtax_cluster::state::ReportedUpTo>())),
    ] {
        println!("virtax-try: {what:<9} {count:>8} items {size:>10} bytes");
    }
    let mut uses = BTreeMap::<&str, usize>::new();
    for segment in &state.segments {
        let kind = match &segment.r#use {
            Some(cluster::segment::Use::Free(_)) => "free",
            Some(cluster::segment::Use::Held(_)) => "held",
            Some(cluster::segment::Use::Sealed(_)) => "sealed",
            None => "none",
        };
        *uses.entry(kind).or_default() += 1;
    }
    println!("virtax-try: segments by use {uses:?}");
    let chains: Vec<usize> = state.volumes.iter().map(|volume| volume.chain.len()).collect();
    println!(
        "virtax-try: volume chains: longest {}, layers in all {}",
        chains.iter().max().copied().unwrap_or(0),
        chains.iter().sum::<usize>()
    );
    let fitted = Fitted {
        kernel: PathBuf::from("/kernel"),
        command_line: String::new(),
        firmware: None,
        inside: None,
        kek: None,
    };
    let clone = timed(10, || state.clone());
    let view = timed(10, || from_cluster(&state, &fitted));
    println!(
        "virtax-try: one decode {} us, one clone {} us, one view built {} us",
        decode.as_micros(),
        clone.as_micros(),
        view.as_micros()
    );
}

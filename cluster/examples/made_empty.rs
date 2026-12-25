//! The ready points of a state written by the `kept_state` or `replay`
//! example that may have a disk holding nothing of its machine's disk
//! (issue 2054): one line each, "POINT DISK sure" when the capture is still
//! noted on the machine's disk, so the worker's word never named the disk's
//! chain; "POINT DISK no-layer" when the disk merely has no frozen layer, as
//! a disk of a machine's disk that held nothing at the hold has too. Then a
//! line "N listed". Prints only that below the tenth rules.
//!
//! cargo run --release -p virtax-cluster --example made_empty -- STATE

use virtax_cluster::apply::made_empty::listed;
use virtax_cluster::state::State;

fn main() -> std::io::Result<()> {
    let Some(path) = std::env::args().nth(1) else {
        return Err(std::io::Error::other("made_empty STATE"));
    };
    let state = State::decode(&std::fs::read(path)?).map_err(std::io::Error::other)?;
    let found = listed(&state);
    for found in &found {
        let how = if found.sure { "sure" } else { "no-layer" };
        println!("{} {} {how}", found.point, found.disk);
    }
    println!("{} listed", found.len());
    Ok(())
}

//! Issue #3053's two loops, on the real parts and a file pool: a machine
//! whose disk is written a little between rounds, hibernated and woken again
//! and again, or captured again and again with only its newest point kept.
//! What the pool holds for the disk must level off: a disk's chain that
//! grows by a frozen layer each round, each keeping its places for good,
//! fills any pool. From rules 17 a disk's frozen layers are merged; but the
//! record takes no merge while a point of the disk waits or its machine is
//! wanted hibernated, and these rounds come faster than a merge is made, so
//! they are not run by default: `--ignored` runs them. They print what the pool holds as they go; the machine's
//! memory is printed too but not held to a level here, since these
//! machines' processes are fakes that have no regions of memory, so their
//! layers of memory are never merged: that is the host module's, tested
//! with it.

use std::path::{Path, PathBuf};
use std::sync::Mutex as Locked;

use virtax_cluster::proto::segment::Use;
use virtax_cluster::proto::stored_layer_name::Name;

use super::super::two_workers::guest::{Guest, Session};
use super::*;

/// How often what the pool holds is read, in rounds.
const ROW: usize = 10;
/// How many places more than at the first row the pool may hold for the
/// machine at any later row: a few beyond what its bytes need.
const BEYOND: u64 = 8;
/// How long the disk's chain may be at any row, whatever it was at the
/// first: its base, a few frozen layers not merged yet, and its live layer.
const LEVEL: usize = 8;

/// The places of the pool held or sealed, by what they are for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Places {
    disk: u64,
    memory: u64,
    state: u64,
    /// The places the record lists free.
    free: u64,
}

impl Places {
    fn all(self) -> u64 {
        self.disk + self.memory + self.state
    }
}

fn places(staged: &Staged) -> Places {
    let agreed = staged.control.repository().agreed().1;
    let mut places = Places::default();
    for segment in agreed.segments().iter() {
        let layer = match &segment.r#use {
            Some(Use::Held(held)) => held.layer.as_ref(),
            Some(Use::Sealed(sealed)) => sealed.layer.as_ref(),
            Some(Use::Free(_)) | None => {
                places.free += 1;
                continue;
            }
        };
        match layer.and_then(|layer| layer.name.as_ref()) {
            Some(Name::Disk(_)) => places.disk += 1,
            Some(Name::Memory(_)) => places.memory += 1,
            Some(Name::State(_)) | None => places.state += 1,
        }
    }
    places
}

/// How many layers the record's chain of volume `disk` has.
fn frozen(staged: &Staged, disk: &str) -> usize {
    staged
        .control
        .repository()
        .agreed()
        .1
        .table::<virtax_cluster::state::Volumes>()
        .get(&String::from(disk))
        .map_or(0, |found| found.chain.len())
}

/// Reads what the pool holds after `round`, says it with every row so far,
/// and fails once it holds more than [`BEYOND`] places for the disk over
/// the first row, or its chain is longer than at the first row.
fn row(
    staged: &Staged,
    what: &str,
    disk: &str,
    round: usize,
    rows: &mut Vec<(usize, Places, usize)>,
) {
    rows.push((round, places(staged), frozen(staged, disk)));
    let table: Vec<String> = rows
        .iter()
        .map(|(round, places, chain)| {
            format!(
                "{round:>4} rounds: disk {:>4}  memory {:>4}  state {:>4}  all {:>4}  free {:>4}  chain {chain:>4}",
                places.disk,
                places.memory,
                places.state,
                places.all(),
                places.free
            )
        })
        .collect();
    eprintln!("{what}, places of the pool held:\n{}", table.join("\n"));
    let (_, first, first_chain) = rows[0];
    let (_, now, chain) = rows[rows.len() - 1];
    assert!(
        now.disk <= first.disk + BEYOND && chain <= first_chain.max(LEVEL),
        "{what}: the disk's places or chain do not level off:\n{}",
        table.join("\n")
    );
}

/// The machine's disk as a guest writes it: one 4 KiB block more each time,
/// each to a block of its own, in sessions of its own with the storage
/// server while the machine runs.
struct Written {
    guest: Arc<Locked<Guest>>,
    blocks: PathBuf,
    volume: String,
}

impl Written {
    fn of(staged: &Staged, machine: &str) -> Self {
        Self {
            guest: Arc::new(Locked::new(Guest::new())),
            blocks: staged.directory.path().join("blocks.sock"),
            volume: format!("dsk-{machine}"),
        }
    }

    async fn session<T: Send + 'static>(
        &self,
        with: impl FnOnce(&mut Guest, &Session) -> T + Send + 'static,
    ) -> T {
        let (guest, blocks, volume) = (
            Arc::clone(&self.guest),
            self.blocks.clone(),
            self.volume.clone(),
        );
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            let _entered = runtime.enter();
            let attachment = attach(&runtime, &blocks, &volume);
            let socket = virtax_storage::vhost_socket(&blocks, &volume.as_str().into());
            let mut guest = guest.lock().unwrap();
            let session = guest.connect(&socket);
            let done = with(&mut guest, &session);
            guest.disconnect(session);
            detach(&runtime, &blocks, &volume, attachment);
            done
        })
        .await
        .expect("the guest's session ends")
    }

    async fn one_more(&self) {
        self.session(|guest, session| {
            guest.write_on(session, guest.handed() + 1);
            guest.drain(session);
            assert_eq!(
                guest.failed,
                Vec::new(),
                "the guest's writes are answered well"
            );
        })
        .await;
    }

    /// The blocks that do not read back as last written.
    async fn read_back(&self) -> Vec<(u64, u64, u64)> {
        self.session(|guest, session| guest.read_back(session))
            .await
    }
}

fn attach(runtime: &tokio::runtime::Handle, blocks: &Path, volume: &str) -> u64 {
    let since = std::time::Instant::now();
    loop {
        let attached = runtime.block_on(
            virtax_storage::storage_client::StorageClient::new(virtax_program::unix_channel(
                blocks.to_path_buf(),
            ))
            .attach(virtax_storage::AttachRequest {
                volume: volume.to_owned(),
                r#as: "boot".to_owned(),
                machine: String::new(),
            }),
        );
        match attached {
            Ok(answer) => return answer.into_inner().attachment,
            Err(status) => {
                assert!(since.elapsed() < PATIENCE, "{volume} is served: {status}");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

fn detach(runtime: &tokio::runtime::Handle, blocks: &Path, volume: &str, attachment: u64) {
    let _ = runtime.block_on(
        virtax_storage::storage_client::StorageClient::new(virtax_program::unix_channel(
            blocks.to_path_buf(),
        ))
        .detach(virtax_storage::DetachRequest {
            volume: volume.to_owned(),
            attachment,
        }),
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "#3053: waits for the record to take a merge while a hibernation is wanted, or to merge a disk with no writer; until then every merge here is refused"]
async fn a_machine_hibernated_and_woken_four_hundred_times_writing_a_little_between_holds_a_level_number_of_places()
 {
    virtax_storage::reserve_for_tests(1 << 30);
    let staged = Staged::up(13).await;
    let machine = "mch-piles-sleeps";
    staged.machine(machine, SMALL).await;
    let written = Written::of(&staged, machine);
    let mut rows = Vec::new();
    for round in 1..=400 {
        written.one_more().await;
        staged.hibernate(machine).await;
        staged.until_phase(machine, model::Phase::Hibernated).await;
        staged.wake(machine).await;
        staged.until_phase(machine, model::Phase::Running).await;
        if round % ROW == 0 {
            row(
                &staged,
                "hibernated and woken",
                &format!("dsk-{machine}"),
                round,
                &mut rows,
            );
        }
    }
    assert_eq!(
        written.read_back().await,
        Vec::new(),
        "every block of the disk reads back as last written"
    );
    staged.down().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "#3053: waits for the record to take a merge while a point of the disk waits; until then a merge is refused whenever the next capture comes first, and the chain levels off only on some runs"]
async fn a_machine_captured_a_hundred_times_keeping_its_newest_point_writing_a_little_between_holds_a_level_number_of_places()
 {
    virtax_storage::reserve_for_tests(1 << 30);
    let staged = Staged::up(14).await;
    let machine = "mch-piles-captured";
    staged.machine(machine, SMALL).await;
    let written = Written::of(&staged, machine);
    let mut rows = Vec::new();
    for round in 1..=100 {
        written.one_more().await;
        staged.capture(machine, &format!("pnt-piles-{round}")).await;
        if round > 1 {
            staged
                .propose(cluster::change::Change::RemovePoint(cluster::RemovePoint {
                    point: format!("pnt-piles-{}", round - 1),
                }))
                .await;
        }
        if round % ROW == 0 {
            row(
                &staged,
                "captured, the newest point kept",
                &format!("dsk-{machine}"),
                round,
                &mut rows,
            );
        }
    }
    assert_eq!(
        written.read_back().await,
        Vec::new(),
        "every block of the disk reads back as last written"
    );
    staged.down().await;
}

/// The fault of #3053 plainly, and the test of its mend: a machine written a
/// little, hibernated and woken again at once, forty times. Its disk's
/// places and chain must hold level.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "#3053: fails until a merge is taken for a machine hibernated and woken with no pause between; the test of whichever way is chosen"]
async fn a_machine_hibernated_and_woken_with_no_pause_between_holds_its_disk_level() {
    virtax_storage::reserve_for_tests(1 << 30);
    let staged = Staged::up(15).await;
    let machine = "mch-piles-no-pause";
    staged.machine(machine, SMALL).await;
    let written = Written::of(&staged, machine);
    let mut rows = Vec::new();
    for round in 1..=40 {
        written.one_more().await;
        staged.hibernate(machine).await;
        staged.until_phase(machine, model::Phase::Hibernated).await;
        staged.wake(machine).await;
        staged.until_phase(machine, model::Phase::Running).await;
        if round % ROW == 0 {
            row(
                &staged,
                "hibernated and woken with no pause",
                &format!("dsk-{machine}"),
                round,
                &mut rows,
            );
        }
    }
    assert_eq!(
        written.read_back().await,
        Vec::new(),
        "every block of the disk reads back as last written"
    );
    staged.down().await;
}

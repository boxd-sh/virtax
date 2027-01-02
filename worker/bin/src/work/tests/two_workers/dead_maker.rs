//! A disk whose maker the cluster holds dead says so: another worker names
//! the maker on it, and the maker's own words take the place of those once
//! it is back, or the words go as the making passes to another.

use super::*;

/// Why disk `id` is not ready, as the agreed state has it.
fn waiting(bench: &Bench, id: &str) -> Option<String> {
    bench
        .agreed()
        .table::<virtax_cluster::state::Disks>()
        .get(&String::from(id))
        .and_then(|disk| disk.waiting.clone())
}

fn being_made(bench: &Bench, id: &str) -> bool {
    bench
        .agreed()
        .table::<virtax_cluster::state::Makings>()
        .get(&String::from(id))
        .is_some()
}

async fn health(bench: &Bench, node: &str, found: cluster::Found) {
    bench
        .propose(cluster::change::Change::Health(cluster::FoundHealth {
            node: node.into(),
            found: found as i32,
        }))
        .await;
}

/// The maker, worker-0, powered off and found dead; then a disk asked for:
/// the disk says it waits for worker-0, and stays unmade.
async fn asked_for_while_the_maker_is_dead(bench: &mut Bench, id: &str) {
    bench.stop_worker(0).await;
    health(bench, "worker-0", cluster::Found::Dead).await;
    bench
        .propose(cluster::change::Change::CreateDisk(cluster::CreateDisk {
            id: id.into(),
            made: None,
            size: DISK,
            described: None,
            live: format!("{id}-live"),
            base: format!("{id}-base"),
        }))
        .await;
    let said = crate::real::waits_for_dead("worker-0");
    let named = bench
        .patient(async {
            while waiting(bench, id).as_ref() != Some(&said) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
    assert!(
        named.is_ok(),
        "the disk says it waits for the dead worker-0: it says {:?}",
        waiting(bench, id)
    );
    assert!(being_made(bench, id), "the disk is not made meanwhile");
}

async fn made_with_no_words(bench: &Bench, id: &str) {
    let made = bench
        .patient(async {
            while being_made(bench, id) || waiting(bench, id).is_some() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
    assert!(
        made.is_ok(),
        "the disk is made and says no more that it waits: made {}, it says {:?}",
        !being_made(bench, id),
        waiting(bench, id)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disk_whose_maker_is_held_dead_names_it_until_it_is_back_and_is_then_made() {
    let mut bench = Bench::up(8, None).await;
    asked_for_while_the_maker_is_dead(&mut bench, "dsk-dead").await;
    health(&bench, "worker-0", cluster::Found::Alive).await;
    // Taken back by the worker that said them, though the maker's program is
    // not running yet to say anything of its own.
    let taken_back = bench
        .patient(async {
            while waiting(&bench, "dsk-dead").is_some() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
    assert!(
        taken_back.is_ok(),
        "the dead words go once worker-0 is held alive: the disk says {:?}",
        waiting(&bench, "dsk-dead")
    );
    assert!(
        being_made(&bench, "dsk-dead"),
        "the disk is not made meanwhile"
    );
    bench.start_worker(0);
    made_with_no_words(&bench, "dsk-dead").await;
    bench.down().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disk_whose_dead_maker_leaves_is_made_by_the_next_and_names_it_no_more() {
    let mut bench = Bench::up(16, None).await;
    asked_for_while_the_maker_is_dead(&mut bench, "dsk-left").await;
    bench
        .propose(cluster::change::Change::Drain(cluster::DrainNode {
            node: "worker-0".into(),
        }))
        .await;
    bench
        .propose(cluster::change::Change::Leave(cluster::LeaveNode {
            node: "worker-0".into(),
        }))
        .await;
    made_with_no_words(&bench, "dsk-left").await;
    bench.down().await;
}

/// A registry that answers every request as a busy one, asking to be asked
/// again in an hour: a disk from one of its images waits on it, the maker's
/// words on the disk saying so and staying as they are. Its image's name.
fn busy_registry() -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let at = listener.local_addr().expect("its address");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else {
                return;
            };
            let mut asked = [0u8; 4096];
            let _ = stream.read(&mut asked);
            let _ = stream.write_all(
                b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 3600\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    format!("{at}/held:1")
}

/// The maker held dead while its make still waits, its program running on:
/// the words said for it take the place of its own, and once it is held
/// alive again its own words are back and the dead words gone, though it has
/// nothing new to say.
#[tokio::test(flavor = "multi_thread")]
async fn a_maker_held_alive_again_puts_its_own_words_back_over_those_said_for_it() {
    let bench = Bench::up(12, None).await;
    let id = "dsk-held";
    bench
        .propose(cluster::change::Change::DiskFromImage(
            cluster::DiskFromImage {
                id: id.into(),
                image: busy_registry(),
                live: format!("{id}-live"),
                ..Default::default()
            },
        ))
        .await;
    let own = bench
        .patient(async {
            loop {
                if let Some(said) = waiting(&bench, id)
                    && said.contains("429 Too Many Requests")
                {
                    return said;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the maker says the disk waits on its busy registry");
    health(&bench, "worker-0", cluster::Found::Dead).await;
    let dead = crate::real::waits_for_dead("worker-0");
    let named = bench
        .patient(async {
            while waiting(&bench, id).as_ref() != Some(&dead) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
    assert!(
        named.is_ok(),
        "the disk names its dead maker: it says {:?}",
        waiting(&bench, id)
    );
    health(&bench, "worker-0", cluster::Found::Alive).await;
    let back = bench
        .patient(async {
            while waiting(&bench, id).as_ref() != Some(&own) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
    assert!(
        back.is_ok(),
        "the maker's own words are back: the disk says {:?}",
        waiting(&bench, id)
    );
    assert!(
        being_made(&bench, id),
        "the disk still waits on its registry"
    );
    bench.down().await;
}

use std::fs;
use std::path::{Path, PathBuf};

use tokio_util::sync::CancellationToken;
use tonic::Request;
use virtax_machine::proto as machine;

use super::*;
use crate::assets::{Assets, seen};
use crate::proto::vmm_server::Vmm;
use crate::proto::{Fittings as Fitted, KernelBoot, TakeRequest, fittings};

struct Two {
    _first: tempfile::TempDir,
    _second: tempfile::TempDir,
    first: PathBuf,
    second: PathBuf,
}

fn library(root: &Path, build: &str) {
    fs::create_dir_all(root.join("init")).expect("dirs");
    fs::write(root.join("init/root"), vec![7u8; 5000]).expect("write");
    fs::write(
        root.join("init/0123abcd"),
        format!("a library, built in {build}\n").repeat(500),
    )
    .expect("write");
}

fn two() -> Two {
    let first = tempfile::tempdir().expect("a directory");
    let second = tempfile::tempdir().expect("a directory");
    library(first.path(), "/home/one/virtax");
    library(second.path(), "/home/two/virtax");
    Two {
        first: first.path().to_path_buf(),
        second: second.path().to_path_buf(),
        _first: first,
        _second: second,
    }
}

fn orders_in(cache: &Path) -> Orders {
    let storage = Storage::new(
        &cache.join("no-storage.sock"),
        tokio::runtime::Handle::current(),
    );
    Orders::new(storage, cache.to_path_buf(), CancellationToken::new())
}

fn state(assets: &str) -> proto::Saved {
    proto::Saved {
        bytes: crate::saved::encode(&crate::proto::saved::State {
            cpus: 1,
            memory: 1 << 30,
            assets: assets.to_owned(),
            ..Default::default()
        }),
    }
}

fn taking(from: &Path, saved: Option<proto::Saved>, seen: Option<proto::Seen>) -> TakeRequest {
    TakeRequest {
        machine: Some(machine::Machine {
            id: "virtax-carried".into(),
            cpus: 1,
            memory: 1 << 30,
            most: Some(machine::Most {
                cpus: 1,
                memory: 1 << 30,
            }),
            blocks: vec![machine::Block {
                name: "boot".into(),
                volume: "boot".into(),
            }],
            boot: Some(machine::Boot {
                by: machine::boot::By::Kernel.into(),
                block: "boot".into(),
            }),
            nets: Vec::new(),
        }),
        fittings: Some(Fitted {
            boot: Some(fittings::Boot::Kernel(KernelBoot {
                kernel: "/nowhere/bzImage".into(),
                command_line: String::new(),
                initramfs: None,
            })),
            taps: Vec::new(),
            memory: None,
            files: Vec::new(),
            state: saved,
            seen,
            assets: Some(proto::Assets {
                from: vec![from.display().to_string()],
            }),
        }),
    }
}

fn made(from: &Path, cache: &Path) -> (SeenName, PathBuf) {
    Assets {
        from: vec![from.to_path_buf()],
    }
    .shown(cache)
    .expect("shown")
    .seen(cache)
    .expect("seen")
}

async fn seen_now(orders: &Orders) -> String {
    orders
        .seen(Request::new(proto::SeenRequest {}))
        .await
        .expect("the vmm says what its machine sees")
        .into_inner()
        .assets
}

fn refusal(status: &Status) -> proto::OtherAssets {
    virtax_program::failure_detail::<proto::OtherAssets>(status, "virtax.vmm.OtherAssets")
        .unwrap_or_else(|| panic!("refused with OtherAssets, not {status:?}"))
}

#[tokio::test]
async fn two_builds_of_one_library_are_other_assets() {
    let two = two();
    let cache = tempfile::tempdir().expect("a directory");
    let (first, _) = made(&two.first, cache.path());
    let (second, _) = made(&two.second, cache.path());
    assert_ne!(first, second);
    let (again, _) = made(&two.first, cache.path());
    assert_eq!(again, first);
}

#[tokio::test]
async fn a_state_without_its_assets_at_hand_is_refused_naming_both() {
    let two = two();
    let elsewhere = tempfile::tempdir().expect("a directory");
    let (taken, _) = made(&two.first, elsewhere.path());
    let cache = tempfile::tempdir().expect("a directory");
    let (handed, _) = made(&two.second, cache.path());
    let orders = orders_in(cache.path());
    let status = orders
        .take(Request::new(taking(
            &two.second,
            Some(state(taken.as_str())),
            None,
        )))
        .await
        .expect_err("a state is not carried on over other assets");
    let other = refusal(&status);
    assert_eq!(other.taken, taken.as_str());
    assert_eq!(other.handed.as_deref(), Some(handed.as_str()));
    assert!(status.message().contains(taken.as_str()), "{status:?}");
    assert!(status.message().contains(handed.as_str()), "{status:?}");
}

#[tokio::test]
async fn a_state_is_carried_on_over_the_assets_handed_with_it() {
    let two = two();
    let elsewhere = tempfile::tempdir().expect("a directory");
    let (taken, file) = made(&two.first, elsewhere.path());
    let cache = tempfile::tempdir().expect("a directory");
    let orders = orders_in(cache.path());
    orders
        .take(Request::new(taking(
            &two.second,
            Some(state(taken.as_str())),
            Some(proto::Seen {
                assets: taken.to_string(),
                file: file.display().to_string(),
            }),
        )))
        .await
        .expect("the vmm takes the machine over the assets its state names");
    assert_eq!(seen_now(&orders).await, taken.as_str());
}

#[tokio::test]
async fn a_state_is_carried_on_over_the_assets_this_worker_kept() {
    let two = two();
    let cache = tempfile::tempdir().expect("a directory");
    let (taken, _) = made(&two.first, cache.path());
    let orders = orders_in(cache.path());
    orders
        .take(Request::new(taking(
            &two.second,
            Some(state(taken.as_str())),
            None,
        )))
        .await
        .expect("the vmm takes the machine over the assets it kept");
    assert_eq!(seen_now(&orders).await, taken.as_str());
}

#[tokio::test]
async fn a_state_is_carried_on_over_its_own_directories_when_they_come_out_the_same() {
    let two = two();
    let elsewhere = tempfile::tempdir().expect("a directory");
    let (taken, _) = made(&two.first, elsewhere.path());
    let cache = tempfile::tempdir().expect("a directory");
    let orders = orders_in(cache.path());
    orders
        .take(Request::new(taking(
            &two.first,
            Some(state(taken.as_str())),
            None,
        )))
        .await
        .expect("the vmm takes the machine over what its directories make");
    assert_eq!(seen_now(&orders).await, taken.as_str());
}

#[tokio::test]
async fn assets_handed_under_a_name_they_do_not_have_are_refused() {
    let two = two();
    let elsewhere = tempfile::tempdir().expect("a directory");
    let (taken, _) = made(&two.first, elsewhere.path());
    let (other, file) = made(&two.second, elsewhere.path());
    let named = elsewhere.path().join("named-wrongly.assets");
    fs::copy(&file, &named).expect("copied");
    let cache = tempfile::tempdir().expect("a directory");
    let orders = orders_in(cache.path());
    let status = orders
        .take(Request::new(taking(
            &two.second,
            Some(state(taken.as_str())),
            Some(proto::Seen {
                assets: taken.to_string(),
                file: named.display().to_string(),
            }),
        )))
        .await
        .expect_err("assets are known by their bytes, not by what they are called");
    let refused = refusal(&status);
    assert_eq!(refused.taken, taken.as_str());
    assert_eq!(refused.handed.as_deref(), Some(other.as_str()));
}

#[tokio::test]
async fn a_state_that_names_no_assets_is_carried_on_as_before() {
    let two = two();
    let cache = tempfile::tempdir().expect("a directory");
    let orders = orders_in(cache.path());
    orders
        .take(Request::new(taking(&two.second, Some(state("")), None)))
        .await
        .expect("an older state is carried on over the directories' assets");
}

#[tokio::test]
async fn what_a_machine_gained_is_seen_under_a_new_name_and_carries_on() {
    let two = two();
    let cache = tempfile::tempdir().expect("a directory");
    let orders = orders_in(cache.path());
    orders
        .take(Request::new(taking(&two.first, None, None)))
        .await
        .expect("taken");
    let before = seen_now(&orders).await;
    let gained = two.second.join("init/0123abcd");
    orders
        .gain(Request::new(proto::GainRequest {
            file: gained.display().to_string(),
            at: "init/4567ef01".into(),
        }))
        .await
        .expect("gained");
    let after = seen_now(&orders).await;
    assert_ne!(before, after);
    assert_eq!(seen_now(&orders).await, after);

    let next = tempfile::tempdir().expect("a directory");
    let file = seen::kept(cache.path(), &after.parse().expect("a name"));
    let carried = orders_in(next.path());
    carried
        .take(Request::new(taking(
            &two.second,
            Some(state(&after)),
            Some(proto::Seen {
                assets: after.clone(),
                file: file.display().to_string(),
            }),
        )))
        .await
        .expect("the machine is carried on over what it gained");
    assert_eq!(seen_now(&carried).await, after);
    carried
        .gain(Request::new(proto::GainRequest {
            file: gained.display().to_string(),
            at: "init/89abcdef".into(),
        }))
        .await
        .expect("the carried machine gains this worker's library");
    let later = seen_now(&carried).await;
    assert_ne!(later, after);
    let opened = seen::open(&seen::kept(next.path(), &later.parse().expect("a name")))
        .expect("the gained assets open");
    assert!(opened.image.bytes() > 0);
}

fn shape() -> Shape {
    Shape {
        size: 1 << 30,
        queues: 2,
        room: Room {
            cpus: 4,
            memory: 2 << 30,
        },
        present: vec![true, true, false, true],
        reporting: true,
        blocks: vec![("data".into(), 2), ("root".into(), 1)],
    }
}

#[test]
fn a_machine_s_shape_comes_back_as_it_was_built() {
    let built = as_built(&shape());
    assert_eq!(built.present, vec![0, 1, 3]);
    assert_eq!(shape_of(&built).expect("a shape"), shape());
}

#[test]
fn a_shape_without_processors_or_queues_is_refused() {
    let mut built = as_built(&shape());
    built.room_cpus = 0;
    assert_eq!(
        shape_of(&built).err().map(|status| status.code()),
        Some(tonic::Code::InvalidArgument)
    );
    let mut built = as_built(&shape());
    built.blocks[0].queues = 0;
    assert_eq!(
        shape_of(&built).err().map(|status| status.code()),
        Some(tonic::Code::InvalidArgument)
    );
}

#[tokio::test]
async fn a_machine_taken_but_not_prepared_is_not_restored_nor_throttled() {
    let two = two();
    let cache = tempfile::tempdir().expect("a directory");
    let orders = orders_in(cache.path());
    orders
        .take(Request::new(taking(&two.second, None, None)))
        .await
        .expect("the machine is taken");
    let restored = orders
        .restore(Request::new(proto::RestoreRequest {
            state: Vec::new(),
            paused: None,
        }))
        .await
        .expect_err("nothing is prepared");
    assert_eq!(restored.code(), tonic::Code::FailedPrecondition);
    let throttled = orders
        .throttle(Request::new(proto::ThrottleRequest { share: 0.5 }))
        .await
        .expect_err("a machine that does not run is not throttled");
    assert_eq!(throttled.code(), tonic::Code::FailedPrecondition);
    for share in [0.0, -1.0, 1.5, f64::NAN] {
        let refused = orders
            .throttle(Request::new(proto::ThrottleRequest { share }))
            .await
            .expect_err("a share out of range is refused");
        assert_eq!(refused.code(), tonic::Code::InvalidArgument, "{share}");
    }
}

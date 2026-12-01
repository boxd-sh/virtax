use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};
use tonic::Code;
use virtax_init_proto::init::root_client::RootClient;
use virtax_init_proto::init::{NoSuchLibrary, NotALibrary, ReplaceRequest, WhichRequest};
use virtax_program::testing::{self, Running};

struct Assets {
    directory: tempfile::TempDir,
    library: String,
}

fn root() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_virtax-init"))
}

fn built_library() -> PathBuf {
    let library = root().with_file_name("libvirtax_init.so");
    assert!(
        library.exists(),
        "{} is missing: cargo test does not build a cdylib, so run cargo build first",
        library.display()
    );
    library
}

fn put(directory: &Path, bytes: &[u8]) -> String {
    let name: String = Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    std::fs::write(directory.join("init").join(&name), bytes).expect("the assets take a file");
    name
}

fn assets() -> Assets {
    let directory = tempfile::tempdir().expect("a directory for the assets");
    std::fs::create_dir(directory.path().join("init")).expect("the assets take a directory");
    let library = put(
        directory.path(),
        &std::fs::read(built_library()).expect("the library is readable"),
    );
    Assets { directory, library }
}

async fn start(assets: &Assets) -> (Running, tonic::transport::Channel) {
    let at = assets.directory.path().join("channel");
    let mut running = Running::start(
        root().to_str().expect("a path in UTF-8"),
        &[
            "--library",
            &assets.library,
            "--assets",
            assets.directory.path().to_str().expect("a path in UTF-8"),
            "--unix",
            at.to_str().expect("a path in UTF-8"),
        ],
    );
    let channel = testing::unix(&mut running, &at).await;
    (running, channel)
}

#[tokio::test]
async fn the_root_loads_the_library_and_both_stop_cleanly() {
    let assets = assets();
    let (mut running, channel) = start(&assets).await;
    RootClient::new(channel)
        .which(WhichRequest {})
        .await
        .expect("the library answers");
    assert_eq!(running.exited(), None, "init ended before it was told to");
    assert!(running.stop().await.success());
}

#[tokio::test]
async fn which_names_the_library_the_root_started() {
    let assets = assets();
    let (running, channel) = start(&assets).await;
    let which = RootClient::new(channel)
        .which(WhichRequest {})
        .await
        .unwrap()
        .into_inner();
    assert_eq!(which.library, assets.library);
    assert!(running.stop().await.success());
}

#[tokio::test]
async fn a_missing_library_is_no_such_library_and_the_one_in_use_stays() {
    let assets = assets();
    let (running, channel) = start(&assets).await;
    let mut root = RootClient::new(channel);
    let missing = "0".repeat(64);
    let status = root
        .replace(ReplaceRequest {
            library: missing.clone(),
        })
        .await
        .unwrap_err();
    assert_eq!(status.code(), Code::NotFound);
    let detail: NoSuchLibrary =
        virtax_program::failure_detail(&status, "virtax.init.NoSuchLibrary").unwrap();
    assert_eq!(detail.library, missing);
    let which = root.which(WhichRequest {}).await.unwrap().into_inner();
    assert_eq!(which.library, assets.library);
    assert!(running.stop().await.success());
}

#[tokio::test]
async fn a_file_that_is_no_library_is_not_a_library() {
    let assets = assets();
    let garbage = put(assets.directory.path(), b"not an ELF file");
    let (running, channel) = start(&assets).await;
    let mut root = RootClient::new(channel);
    let status = root
        .replace(ReplaceRequest {
            library: garbage.clone(),
        })
        .await
        .unwrap_err();
    assert_eq!(status.code(), Code::InvalidArgument);
    let detail: NotALibrary =
        virtax_program::failure_detail(&status, "virtax.init.NotALibrary").unwrap();
    assert_eq!(detail.library, garbage);
    let which = root.which(WhichRequest {}).await.unwrap().into_inner();
    assert_eq!(which.library, assets.library);
    assert!(running.stop().await.success());
}

#[tokio::test]
async fn replace_swaps_the_library_and_the_root_keeps_serving() {
    let assets = assets();
    let mut other = std::fs::read(built_library()).unwrap();
    other.extend_from_slice(b"another version");
    let next = put(assets.directory.path(), &other);
    let (mut running, channel) = start(&assets).await;
    let answer = RootClient::new(channel)
        .replace(ReplaceRequest {
            library: next.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(answer.library, next);
    let at = assets.directory.path().join("channel");
    let mut which = None;
    for _ in 0..100 {
        let mut root = RootClient::new(testing::unix(&mut running, &at).await);
        match root.which(WhichRequest {}).await {
            Ok(answer) if answer.get_ref().library == next => {
                which = Some(answer.into_inner().library);
                break;
            }
            _ => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
    assert_eq!(which, Some(next));
    assert_eq!(running.exited(), None);
    assert!(running.stop().await.success());
}

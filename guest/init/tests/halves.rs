use std::path::Path;
use std::time::Duration;

use virtax_program::testing::Running;

#[tokio::test]
async fn the_root_loads_the_library_and_both_stop_cleanly() {
    let root = Path::new(env!("CARGO_BIN_EXE_virtax-init"));
    let library = root.with_file_name("libvirtax_init.so");
    assert!(
        library.exists(),
        "{} is missing: cargo test does not build a cdylib, so run cargo build first",
        library.display()
    );
    let mut running = Running::start(
        root.to_str().unwrap(),
        &["--library", library.to_str().unwrap()],
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(running.exited(), None, "init ended before it was told to");
    assert!(running.stop().await.success());
}

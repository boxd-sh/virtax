use std::net::SocketAddr;
use std::process::Command;

use virtax_control_api::PORT;
use virtax_program::testing::{Running, loopback, tcp};

#[tokio::test]
async fn a_control_node_that_stops_keeps_every_change_it_applied() {
    tokio::time::timeout(std::time::Duration::from_secs(120), async {
        let directory = tempfile::tempdir().unwrap();
        let address = loopback();
        let config = directory.path().join("control.toml");
        std::fs::write(
            &config,
            format!(
                r#"
                [common]
                controls = [{{ name = "ctl-0", at = "{address}" }}]
                kek = "kek"
                node_key = "node-key"

                [own]
                name = "ctl-0"
                at = "{address}"
                listen = "{address}"
                keep = "{keep}"
                "#,
                keep = directory.path().join("keep").display()
            ),
        )
        .unwrap();
        let program = env!("CARGO_BIN_EXE_virtax-control");
        let mut running = Running::start(program, &["--config", config.to_str().unwrap()]);
        let api = tcp(&mut running, SocketAddr::new(address.into(), PORT)).await;
        let names: Vec<String> = (0..5).map(|at| format!("key-{at}")).collect();
        for name in &names {
            loop {
                let made = Command::new(program)
                    .args(["key", "--config", config.to_str().unwrap(), "--name", name])
                    .output()
                    .unwrap();
                if made.status.success() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }
        drop(api);
        assert!(running.stop().await.success());
        let copy = tempfile::tempdir().unwrap();
        let copied = std::process::Command::new("cp")
            .args(["-a"])
            .arg(directory.path().join("keep/control"))
            .arg(copy.path().join("keep"))
            .status()
            .unwrap();
        assert!(copied.success());
        let replayed = virtax_cluster::raft::replay(&copy.path().join("keep"), None)
            .await
            .unwrap();
        assert_eq!(
            replayed.from,
            Some(replayed.at),
            "the store stands at the log's end: nothing applied was left unkept"
        );
        let state = replayed.state;
        let held: Vec<String> = state
            .table::<virtax_cluster::state::Keys>()
            .in_order()
            .filter_map(|kept| kept.key.as_ref())
            .map(|key| key.name.clone())
            .collect();
        for name in &names {
            assert!(held.contains(name), "{name} is kept: {held:?}");
        }
    })
    .await
    .unwrap();
}

use std::net::SocketAddr;
use std::process::Command;

use tonic::Code;
use virtax_control_api::PORT;
use virtax_control_api::access::access_client::AccessClient;
use virtax_control_api::access::{self, me_answer};
use virtax_control_api::proof::Proof;
use virtax_program::testing::{Running, loopback, tcp};

#[tokio::test]
async fn the_operator_makes_a_key_with_the_configuration_alone() {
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

        let refused = AccessClient::new(api.clone())
            .me(access::MeRequest {})
            .await
            .unwrap_err();
        assert_eq!(refused.code(), Code::PermissionDenied);

        let made = loop {
            let made = Command::new(program)
                .args(["key", "--config", config.to_str().unwrap(), "--name", "run"])
                .output()
                .unwrap();
            if made.status.success() {
                break made;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        };
        let secret = String::from_utf8(made.stdout).unwrap();
        let secret = secret.trim_end();
        assert!(secret.starts_with("vxk_"));

        let me = AccessClient::with_interceptor(api.clone(), Proof::new(secret).unwrap())
            .me(access::MeRequest {})
            .await
            .unwrap()
            .into_inner();
        assert_eq!(me.person.unwrap().id, "operator");
        let Some(me_answer::With::Key(kept)) = me.with else {
            panic!("the caller is a key");
        };

        let run = |arguments: &[&str]| {
            let mut all = arguments.to_vec();
            all.extend(["--config", config.to_str().unwrap()]);
            let ran = Command::new(program).args(&all).output().unwrap();
            assert!(
                ran.status.success(),
                "{arguments:?}: {}",
                String::from_utf8_lossy(&ran.stderr)
            );
            String::from_utf8(ran.stdout).unwrap()
        };
        let other = run(&["key", "--name", "smoke"]);
        let listed = run(&["keys"]);
        assert!(listed.contains(&kept), "{listed}");
        assert!(listed.contains("smoke"), "{listed}");
        assert_eq!(listed.lines().count(), 3);
        let smoke = listed
            .lines()
            .find(|line| line.contains("smoke"))
            .and_then(|line| line.split('\t').next())
            .unwrap()
            .to_owned();
        run(&["revoke", &smoke]);
        let listed = run(&["keys"]);
        assert!(!listed.contains("smoke"), "{listed}");
        assert_eq!(listed.lines().count(), 2);
        let revoked =
            AccessClient::with_interceptor(api.clone(), Proof::new(other.trim_end()).unwrap())
                .me(access::MeRequest {})
                .await
                .unwrap_err();
        assert_eq!(revoked.code(), Code::PermissionDenied);
        let again = Command::new(program)
            .args(["revoke", &smoke, "--config", config.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(!again.status.success());

        drop(api);
        assert!(running.stop().await.success());
    })
    .await
    .expect("the test finishes within two minutes");
}

#[tokio::test]
async fn the_operator_makes_and_revokes_keys_on_any_control_node_of_three() {
    tokio::time::timeout(std::time::Duration::from_secs(120), async {
        let directory = tempfile::tempdir().unwrap();
        let base = loopback().octets();
        let at = |n: u8| std::net::Ipv4Addr::new(127, base[1], base[2], n);
        let controls: Vec<String> = (1..=3)
            .map(|n| format!(r#"{{ name = "ctl-{n}", at = "{}" }}"#, at(n)))
            .collect();
        let program = env!("CARGO_BIN_EXE_virtax-control");
        let mut configs = Vec::new();
        let mut running = Vec::new();
        for n in 1..=3u8 {
            let config = directory.path().join(format!("control-{n}.toml"));
            std::fs::write(
                &config,
                format!(
                    r#"
                    [common]
                    controls = [{controls}]
                    kek = "kek"
                    node_key = "node-key"

                    [own]
                    name = "ctl-{n}"
                    at = "{address}"
                    listen = "{address}"
                    keep = "{keep}"
                    "#,
                    controls = controls.join(", "),
                    address = at(n),
                    keep = directory.path().join(format!("keep-{n}")).display()
                ),
            )
            .unwrap();
            running.push(Running::start(
                program,
                &["--config", config.to_str().unwrap()],
            ));
            configs.push(config);
        }
        let run = |config: &std::path::Path, arguments: &[&str]| {
            let mut all = arguments.to_vec();
            all.extend(["--config", config.to_str().unwrap()]);
            Command::new(program).args(&all).output().unwrap()
        };
        let made = loop {
            let made = run(&configs[0], &["key", "--name", "first"]);
            if made.status.success() {
                break made;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        };
        let secret = String::from_utf8(made.stdout).unwrap();
        let api = tcp(&mut running[0], SocketAddr::new(at(1).into(), PORT)).await;
        let mut asking =
            AccessClient::with_interceptor(api.clone(), Proof::new(secret.trim_end()).unwrap());
        let me = loop {
            match asking.me(access::MeRequest {}).await {
                Ok(me) => break me.into_inner(),
                Err(status) if status.code() == Code::PermissionDenied => {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                Err(status) => panic!("me failed: {status}"),
            }
        };
        assert_eq!(me.person.unwrap().id, "operator");
        // The keys named "everywhere" the node lists now.
        let everywhere = |config: &std::path::Path| {
            String::from_utf8(run(config, &["keys"]).stdout)
                .unwrap()
                .lines()
                .filter(|line| line.contains("everywhere"))
                .count()
        };
        for config in &configs {
            let before = everywhere(config);
            let mut made = run(config, &["key", "--name", "everywhere"]);
            for _ in 0..50 {
                let said = String::from_utf8_lossy(&made.stderr).into_owned();
                if made.status.success() {
                    break;
                }
                // A leader that changes while the change is put answers that
                // it may or may not have been made: look, as a person would,
                // and try again only once it is plainly not there.
                if said.contains("may or may not have been made") {
                    let mut there = false;
                    for _ in 0..25 {
                        if everywhere(config) > before {
                            there = true;
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    }
                    if there {
                        break;
                    }
                } else if !said.contains("no control node is leading right now") {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                made = run(config, &["key", "--name", "everywhere"]);
            }
            assert!(
                made.status.success() || everywhere(config) > before,
                "{}",
                String::from_utf8_lossy(&made.stderr)
            );
        }
        let listed_with = |config: &std::path::Path, lines: usize| {
            let mut listed = String::new();
            for _ in 0..50 {
                listed = String::from_utf8(run(config, &["keys"]).stdout).unwrap();
                if listed.lines().count() == lines {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            listed
        };
        let listed = listed_with(&configs[1], 5);
        assert_eq!(listed.lines().count(), 5, "{listed}");
        let one = listed
            .lines()
            .find(|line| line.contains("everywhere"))
            .and_then(|line| line.split('\t').next())
            .unwrap()
            .to_owned();
        let revoked = run(&configs[2], &["revoke", &one]);
        assert!(
            revoked.status.success(),
            "{}",
            String::from_utf8_lossy(&revoked.stderr)
        );
        let listed = listed_with(&configs[0], 4);
        assert_eq!(listed.lines().count(), 4, "{listed}");
        drop(api);
        for node in running {
            assert!(node.stop().await.success());
        }
    })
    .await
    .expect("the test finishes within two minutes");
}

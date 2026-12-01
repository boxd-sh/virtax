use std::process::{Command, Output};

const CLI: &str = env!("CARGO_BIN_EXE_vx");

fn vx(words: &[&str]) -> Output {
    Command::new(CLI)
        .args(words)
        .env_remove("VIRTAX_API")
        .env_remove("VIRTAX_API_KEY")
        .env("HOME", std::env::temp_dir().join("vx-cluster-tests"))
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("vx runs")
}

fn usage(words: &[&str]) -> String {
    let output = vx(words);
    assert!(output.status.success());
    String::from_utf8(output.stdout).expect("text")
}

fn invalid(words: &[&str]) {
    let output = vx(words);
    assert_eq!(output.status.code(), Some(2));
    let problem = String::from_utf8(output.stderr).expect("text");
    assert!(problem.starts_with("error: "), "{problem}");
}

#[test]
fn node_lists_its_commands() {
    let usage = usage(&["node", "--help"]);
    for command in [
        "list", "join", "get", "undrain", "drain", "exclude", "include", "leave",
    ] {
        assert!(usage.contains(command), "{command}");
    }
}

#[test]
fn join_offers_its_kinds() {
    let usage = usage(&["node", "join", "--help"]);
    assert!(usage.contains("worker or ingress"));
    assert!(usage.contains("<NAME>") && usage.contains("<KIND>") && usage.contains("<AT>"));
}

#[test]
fn join_takes_only_a_worker_or_an_ingress_node() {
    invalid(&["node", "join", "c-1", "control", "10.0.0.1"]);
}

#[test]
fn cluster_lists_its_commands() {
    let usage = usage(&["cluster", "--help"]);
    assert!(usage.contains("leader") && usage.contains("events"));
}

#[test]
fn events_start_after_a_position() {
    let usage = usage(&["cluster", "events", "--help"]);
    for flag in ["--after", "--machine", "--node"] {
        assert!(usage.contains(flag), "{flag}");
    }
    invalid(&["cluster", "events", "--after", "soon"]);
}

mod fake_control;

use fake_control::{serve, text};

#[tokio::test(flavor = "multi_thread")]
async fn nodes_list_controls_then_members_by_name() {
    let fake = serve("127.42.0.1").await;
    let output = fake.vx(&["node", "list"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let listed = text(&output.stdout);
    let names: Vec<&str> = listed
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    assert_eq!(names, ["NAME", "c-1", "c-2", "i-1", "w-1", "w-2"]);
    assert!(
        listed.contains("w-2   worker   w-2.example  draining    excluded   alive"),
        "{listed}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn drain_says_the_worker_is_draining() {
    let fake = serve("127.42.0.2").await;
    let output = fake.vx(&["node", "drain", "w-3"]).await;
    assert_eq!(text(&output.stdout), "Worker w-3 is draining.\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn events_are_lines_as_they_arrive() {
    let fake = serve("127.42.0.3").await;
    let output = fake.vx(&["cluster", "events", "--after", "10"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "2027-01-01 00:00:00Z  11  machine-phase  m-1 stopped → running\n2027-01-01 00:00:01Z  12  disk-ready  d-1\n"
    );
    let output = fake.vx(&["cluster", "events", "--json"]).await;
    let lines: Vec<serde_json::Value> = text(&output.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).expect("a line of JSON"))
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[1]["diskReady"]["disk"], "d-1");
}

#[tokio::test(flavor = "multi_thread")]
async fn leader_goes_on_until_interrupted() {
    use tokio::io::AsyncBufReadExt;

    let fake = serve("127.42.0.4").await;
    let mut child = fake
        .command(&["cluster", "leader"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("vx starts");
    let stdout = child.stdout.take().expect("its output");
    let mut lines = tokio::io::BufReader::new(stdout).lines();
    let first = lines.next_line().await.expect("a line").expect("a leader");
    assert_eq!(first, "c-1 (127.42.0.4) leads.");
    let pid = child.id().expect("a pid").to_string();
    let killed = tokio::process::Command::new("kill")
        .args(["-INT", &pid])
        .status()
        .await
        .expect("kill runs");
    assert!(killed.success());
    let status = child.wait().await.expect("vx ends");
    assert_eq!(status.code(), Some(130));
    assert_eq!(lines.next_line().await.expect("the end"), None);
}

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

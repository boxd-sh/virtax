use std::process::{Command, Output};

const CLI: &str = env!("CARGO_BIN_EXE_vx");

fn vx(words: &[&str]) -> Output {
    Command::new(CLI)
        .args(words)
        .env_remove("VIRTAX_API")
        .env_remove("VIRTAX_API_KEY")
        .env("HOME", std::env::temp_dir().join("vx-storage-tests"))
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("vx runs")
}

fn usage(words: &[&str]) -> String {
    let output = vx(words);
    assert!(output.status.success());
    String::from_utf8(output.stdout).expect("text")
}

fn invalid(words: &[&str]) -> String {
    let output = vx(words);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let problem = String::from_utf8(output.stderr).expect("text");
    assert!(problem.starts_with("error: "), "{problem}");
    problem
}

#[test]
fn disk_lists_its_commands() {
    let usage = usage(&["disk", "--help"]);
    for command in [
        "create",
        "from-image",
        "from-url",
        "copy",
        "grow",
        "get",
        "list",
        "update",
        "wait",
        "remove",
    ] {
        assert!(usage.contains(command), "{command}");
    }
}

#[test]
fn point_and_network_list_their_commands() {
    let points = usage(&["point", "--help"]);
    for command in ["get", "list", "update", "wait", "remove"] {
        assert!(points.contains(command), "{command}");
    }
    let networks = usage(&["network", "--help"]);
    for command in ["create", "get", "list", "update", "remove"] {
        assert!(networks.contains(command), "{command}");
    }
}

#[test]
fn from_image_has_its_flags() {
    let usage = usage(&["disk", "from-image", "--help"]);
    for flag in [
        "<IMAGE>",
        "--username",
        "--password",
        "--password-stdin",
        "--name",
        "--label",
        "--tag",
    ] {
        assert!(usage.contains(flag), "{flag}");
    }
}

#[test]
fn disk_list_has_its_switches() {
    let usage = usage(&["disk", "list", "--help"]);
    assert!(usage.contains("--frozen") && usage.contains("--unused"));
    assert!(usage.contains("only disks that no machine has as a block"));
}

#[test]
fn point_list_narrows_by_machine() {
    let usage = usage(&["point", "list", "--help"]);
    assert!(usage.contains("--machine") && usage.contains("only the points of this machine"));
}

#[test]
fn a_password_needs_a_username() {
    let problem = invalid(&["disk", "from-image", "nginx", "--password-stdin"]);
    assert_eq!(problem, "error: a password needs --username\n");
}

#[test]
fn grow_needs_a_size() {
    invalid(&["disk", "grow", "d-1"]);
}

#[test]
fn update_takes_no_unknown_flag() {
    invalid(&["network", "update", "n-1", "--colour", "red"]);
}

mod fake_control;

use fake_control::{serve, text};

#[tokio::test(flavor = "multi_thread")]
async fn get_shows_a_disk() {
    let fake = serve("127.41.0.1").await;
    let output = fake.vx(&["disk", "get", "d-1"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "       ID: d-1\n     Name: web\n     Size: 20 GiB\n    State: ready\n    Image: docker.io/library/nginx:1.29\n  Command: nginx -g daemon off;\nVariables: PATH\n   Labels: team=edge\n\n"
    );
    let output = fake.vx(&["disk", "get", "d-1", "--json"]).await;
    let answer: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON");
    assert_eq!(answer["id"], "d-1");
    assert_eq!(answer["says"]["image"], "docker.io/library/nginx:1.29");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_disk_is_missing() {
    let fake = serve("127.41.0.2").await;
    let output = fake.vx(&["disk", "get", "d-9"]).await;
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(text(&output.stderr), "error: no such disk\n  disk: d-9\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_fails_when_the_disk_could_not_be_made() {
    let fake = serve("127.41.0.3").await;
    let output = fake.vx(&["disk", "wait", "d-3"]).await;
    assert_eq!(output.status.code(), Some(4));
    assert!(output.stdout.is_empty());
    let said = text(&output.stderr);
    assert!(said.contains("Waiting for the disk d-3…"), "{said}");
    assert!(said.ends_with(
        "error: the disk could not be made\n  disk: d-3\n  why: the image does not exist\n"
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_list_says_so() {
    let fake = serve("127.41.0.4").await;
    let output = fake.vx(&["disk", "list", "--frozen"]).await;
    assert_eq!(text(&output.stdout), "No disks.\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn get_shows_a_point() {
    let fake = serve("127.41.0.5").await;
    let output = fake.vx(&["point", "get", "p-1"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "        ID: p-1\n   Machine: m-1\n     Ready: no\n      Kind: oci\nProcessors: 2\n    Memory: 1 GiB\n     Disks: boot  d-7\n      Tags: nightly\n\n"
    );
}

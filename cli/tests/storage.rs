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

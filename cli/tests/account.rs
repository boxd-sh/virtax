use std::process::{Command, Output};

const CLI: &str = env!("CARGO_BIN_EXE_vx");

fn vx(words: &[&str]) -> Output {
    Command::new(CLI)
        .args(words)
        .env_remove("VIRTAX_API")
        .env_remove("VIRTAX_API_KEY")
        .env("HOME", std::env::temp_dir().join("vx-account-tests"))
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("vx runs")
}

fn usage(words: &[&str]) -> String {
    let output = vx(words);
    assert!(output.status.success());
    String::from_utf8(output.stdout).expect("text")
}

#[test]
fn login_names_its_api() {
    let usage = usage(&["login", "--help"]);
    assert!(usage.contains("--api"));
    assert!(
        usage.contains("the API's name in DNS; else VIRTAX_API, else the API signed in to last")
    );
}

#[test]
fn key_lists_its_commands() {
    let commands = usage(&["key", "--help"]);
    for command in ["create", "list", "get", "update", "revoke"] {
        assert!(commands.contains(command), "{command}");
    }
    assert!(usage(&["key", "create", "--help"]).contains("--expires"));
}

#[test]
fn whoami_without_an_api_is_invalid() {
    let output = vx(&["whoami"]);
    assert_eq!(output.status.code(), Some(2));
    let problem = String::from_utf8(output.stderr).expect("text");
    assert_eq!(
        problem,
        "error: vx does not know which API to call: sign in with vx login --api NAME, or set VIRTAX_API\n"
    );
}

#[test]
fn login_takes_no_argument() {
    let output = vx(&["login", "somewhere"]);
    assert_eq!(output.status.code(), Some(2));
}

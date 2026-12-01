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

mod fake_control;

use fake_control::{serve, text};

#[tokio::test(flavor = "multi_thread")]
async fn whoami_says_the_key() {
    let fake = serve("127.43.0.1").await;
    let output = fake.vx(&["whoami"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        " Email: ada@example.com\n  Name: Ada\nPerson: p-1\n   API: 127.43.0.1\n  With: the API key k-1\n\n"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_key_warns_that_its_secret_is_shown_once() {
    let fake = serve("127.43.0.2").await;
    let output = fake
        .vx(&[
            "key",
            "create",
            "--name",
            "ci",
            "--expires",
            "2027-06-01T00:00:00Z",
        ])
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stderr),
        "warning: the secret is shown this once and cannot be got again; give it to the program as VIRTAX_API_KEY\n"
    );
    assert_eq!(
        text(&output.stdout),
        "     ID: k-2\n Secret: vxk_secret\n   Name: ci\nExpires: 2027-06-01 00:00:00Z\n\n"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn login_pairs_remembers_and_logout_forgets() {
    let fake = serve("127.43.0.3").await;
    let output = fake
        .command(&["login", "--api", "127.43.0.3"])
        .env_remove("VIRTAX_API")
        .env_remove("VIRTAX_API_KEY")
        .output()
        .await
        .expect("vx runs");
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let said = text(&output.stderr);
    assert!(
        said.contains("Open https://console.example/pair and approve the code ABCD-1234\n"),
        "{said}"
    );
    assert!(said.contains("Waiting for approval…\n"), "{said}");
    assert_eq!(
        text(&output.stdout),
        "Signed in to 127.43.0.3 as ada@example.com until 2027-01-31 00:00:00Z.\n"
    );
    let me = fake
        .command(&["whoami"])
        .env_remove("VIRTAX_API")
        .env_remove("VIRTAX_API_KEY")
        .output()
        .await
        .expect("vx runs");
    assert!(
        text(&me.stdout).contains("With: a session"),
        "{}",
        text(&me.stderr)
    );
    let out = fake
        .command(&["logout"])
        .env_remove("VIRTAX_API")
        .env_remove("VIRTAX_API_KEY")
        .output()
        .await
        .expect("vx runs");
    assert_eq!(text(&out.stdout), "Signed out of 127.43.0.3.\n");
    let after = fake
        .command(&["whoami"])
        .env_remove("VIRTAX_API")
        .env_remove("VIRTAX_API_KEY")
        .output()
        .await
        .expect("vx runs");
    assert_eq!(after.status.code(), Some(2));
}

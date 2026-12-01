use std::process::{Command, Output};

fn vx(words: &[&str]) -> Output {
    let home = std::env::temp_dir().join(format!("vx-output-{}", std::process::id()));
    Command::new(env!("CARGO_BIN_EXE_vx"))
        .args(words)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env_remove("VIRTAX_API")
        .env_remove("VIRTAX_API_KEY")
        .output()
        .expect("vx runs")
}

#[test]
fn an_unreadable_command_line_is_a_plain_problem_and_exits_2() {
    let out = vx(&["machine", "--bogus"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "error: unexpected argument '--bogus' found\n"
    );
}

#[test]
fn with_json_a_problem_is_its_fields_on_standard_error() {
    let out = vx(&["--json", "nosuch"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let fields: serde_json::Value = serde_json::from_slice(&out.stderr).expect("json");
    assert_eq!(
        fields,
        serde_json::json!({"failure": "invalid", "reason": "unrecognized subcommand 'nosuch'"})
    );
}

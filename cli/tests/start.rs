use std::process::Command;

const CLI: &str = env!("CARGO_BIN_EXE_virtax-cli");

#[test]
fn starts_and_ends_cleanly_with_nothing_to_do() {
    let output = Command::new(CLI).output().unwrap();
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
}

#[test]
fn prints_its_usage() {
    let output = Command::new(CLI).arg("--help").output().unwrap();
    assert!(output.status.success());
    let usage = String::from_utf8(output.stdout).unwrap();
    assert!(usage.contains("--json") && usage.contains("--help"));
    assert!(!usage.contains("-h,"));
}

#[test]
fn an_unknown_flag_is_an_invalid_failure() {
    let output = Command::new(CLI).arg("--loud").output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let problem = String::from_utf8(output.stderr).unwrap();
    assert!(problem.starts_with("error: "));
    assert_eq!(problem.lines().count(), 1);
}

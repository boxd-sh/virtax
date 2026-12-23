//! The cluster file from standard input (`up -`): read whole and judged as the same file by its path is, its state in
//! the directory the installer runs in unless --state names another, and refused in words when standard input holds
//! nothing.

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const INSTALLER: &str = env!("CARGO_BIN_EXE_virtax-install");

fn example() -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("cluster.example.toml"))
        .expect("the example")
}

/// `virtax-install up ARGS --dry-run`, run in `cwd`, with `input` on its standard input.
fn up(cwd: &Path, args: &[&str], input: &str) -> Output {
    let mut child = Command::new(INSTALLER)
        .current_dir(cwd)
        .arg("up")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the installer runs");
    child
        .stdin
        .take()
        .expect("its input")
        .write_all(input.as_bytes())
        .expect("written");
    child.wait_with_output().expect("it ends")
}

fn said(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn a_file_piped_in_gives_the_dry_run_of_the_same_file_by_its_path_its_state_where_the_installer_runs()
 {
    let beside = tempfile::tempdir().expect("the file's directory");
    let file = beside.path().join("cluster.toml");
    std::fs::write(&file, example()).expect("the file");
    let here = tempfile::tempdir().expect("where the installer runs");

    let by_path = up(
        here.path(),
        &[file.to_str().expect("a path"), "--dry-run"],
        "",
    );
    let piped = up(here.path(), &["-", "--dry-run"], &example());
    assert!(
        by_path.status.success() && piped.status.success(),
        "{}\n{}",
        said(&by_path),
        said(&piped)
    );
    assert!(
        here.path().join(".virtax-state").is_dir(),
        "the piped file's state is where the installer runs"
    );
    assert!(
        beside.path().join(".virtax-state").is_dir(),
        "the path's state is beside the file"
    );

    let by_path = said(&by_path)
        .replace(&file.display().to_string(), "FILE")
        .replace(
            &beside.path().join(".virtax-state").display().to_string(),
            "STATE",
        );
    let piped = said(&piped).replace("standard input", "FILE").replace(
        &std::path::Path::new(".")
            .join(".virtax-state")
            .display()
            .to_string(),
        "STATE",
    );
    assert_eq!(
        by_path, piped,
        "the same run but for the file's name and the state's place"
    );
    assert!(
        piped.starts_with("virtax-install: the cluster file is FILE, and its state is in STATE\n"),
        "{piped}"
    );
}

#[test]
fn state_names_the_state_of_a_file_piped_in() {
    let here = tempfile::tempdir().expect("where the installer runs");
    let state = here.path().join("elsewhere");
    let run = up(
        here.path(),
        &["-", "--state", state.to_str().expect("a path"), "--dry-run"],
        &example(),
    );
    assert!(run.status.success(), "{}", said(&run));
    assert!(state.is_dir() && !here.path().join(".virtax-state").exists());
    assert!(said(&run).contains(&format!("its state is in {}", state.display())));
}

#[test]
fn an_empty_standard_input_is_refused_in_words() {
    let here = tempfile::tempdir().expect("where the installer runs");
    let run = up(here.path(), &["-", "--dry-run"], "");
    assert!(!run.status.success());
    assert!(
        said(&run).contains(
            "standard input held nothing: the cluster file is read from it whole when its path is -"
        ),
        "{}",
        said(&run)
    );
    assert!(!here.path().join(".virtax-state").exists(), "nothing made");
}

#[test]
fn a_mistake_in_a_piped_file_is_refused_in_the_words_of_the_same_file_by_its_path() {
    let wrong = example().replacen("[[control]]", "[[control]]\nunknown_key = 1", 1);
    let beside = tempfile::tempdir().expect("the file's directory");
    let file = beside.path().join("cluster.toml");
    std::fs::write(&file, &wrong).expect("the file");
    let here = tempfile::tempdir().expect("where the installer runs");
    let by_path = up(
        here.path(),
        &[file.to_str().expect("a path"), "--dry-run"],
        "",
    );
    let piped = up(here.path(), &["-", "--dry-run"], &wrong);
    assert!(!by_path.status.success() && !piped.status.success());
    let words = |output: &Output| {
        let said = String::from_utf8_lossy(&output.stderr).into_owned();
        said[said.find("invalid cluster spec in").expect("the refusal")..].to_owned()
    };
    assert_eq!(
        words(&by_path).replace(&file.display().to_string(), "standard input"),
        words(&piped)
    );
    assert!(
        String::from_utf8_lossy(&piped.stderr).contains("invalid cluster spec in standard input")
    );
}

/// A run's first line says where its file and state are, before anything else it says: the warning of an example name
/// comes after it.
#[test]
fn the_first_line_comes_before_an_example_name_s_warning() {
    let with_example = example().replacen(
        "# dns = { address = \"203.0.113.11\", name = \"ns1.example.com\" }",
        "dns = { address = \"203.0.113.11\", name = \"ns1.example.com\" }",
        1,
    );
    assert_ne!(
        with_example,
        example(),
        "the example's DNS line is there to uncomment"
    );
    let here = tempfile::tempdir().expect("where the installer runs");
    let run = up(here.path(), &["-", "--dry-run"], &with_example);
    let stdout = String::from_utf8_lossy(&run.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert!(
        lines[0].starts_with("virtax-install: the cluster file is standard input"),
        "{stdout}"
    );
    assert!(lines[1].starts_with("virtax-install: warning:"), "{stdout}");
}

//! The cluster file the Terraform provider renders from a file that sets every name it has is read as the installer
//! reads any cluster file: it is loaded and judged, as far as a dry run judges it, without reaching a host. A name the
//! provider writes that the installer does not take fails here.

use std::path::Path;
use std::process::Command;

#[test]
fn the_file_the_provider_renders_from_every_name_is_taken() {
    let rendered = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../terraform/internal/provider/testdata/every-name.rendered.toml");
    let state = tempfile::tempdir().expect("a state directory");
    let run = Command::new(env!("CARGO_BIN_EXE_virtax-install"))
        .arg("up")
        .arg(&rendered)
        .arg("--state")
        .arg(state.path())
        .arg("--dry-run")
        .output()
        .expect("the installer runs");
    assert!(
        run.status.success(),
        "the installer refuses {}:\n{}{}",
        rendered.display(),
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        String::from_utf8_lossy(&run.stdout).contains("a dry run reaches no host"),
        "the dry run did not end as a dry run:\n{}",
        String::from_utf8_lossy(&run.stdout)
    );
}

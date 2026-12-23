//! The usage names the program virtax-install on every system: on Windows
//! too, where the program's file is virtax-install.exe.

use std::process::Command;

const INSTALLER: &str = env!("CARGO_BIN_EXE_virtax-install");

fn said(args: &[&str]) -> String {
    let output = Command::new(INSTALLER)
        .args(args)
        .output()
        .expect("the installer runs");
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).expect("text")
}

#[test]
fn the_usage_names_the_program_virtax_install_whatever_its_file_is_called() {
    for (args, wanted) in [
        (&["--help"][..], "Usage: virtax-install <COMMAND>"),
        (&["up", "--help"][..], "Usage: virtax-install up "),
        (&["init", "--help"][..], "Usage: virtax-install init "),
    ] {
        let usage = said(args);
        assert!(usage.contains(wanted), "{args:?}: {usage}");
        assert!(!usage.contains(".exe"), "{args:?}: {usage}");
    }
}

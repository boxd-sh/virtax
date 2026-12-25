//! What a root test says it skipped reaches ./check's file whole, however many
//! tests write it at once.

use std::collections::BTreeSet;

#[test]
fn lines_written_side_by_side_by_many_tests_each_arrive_whole() {
    let dir = tempfile::tempdir().expect("a directory");
    let file = dir.path().join("skipped");
    std::fs::write(&file, "").expect("./check makes the file");
    let written: BTreeSet<String> = (0..16)
        .flat_map(|test| {
            (0..200).map(move |line| {
                format!(
                    "SKIPPED as_root_test_{test}_{line}: this kernel makes no link of the kinds bond, vrf; worker/kernel/try/in-stock-vm runs it in a stock kernel"
                )
            })
        })
        .collect();
    std::thread::scope(|scope| {
        for test in 0..16 {
            let (file, written) = (&file, &written);
            scope.spawn(move || {
                let prefix = format!("SKIPPED as_root_test_{test}_");
                for line in written.iter().filter(|line| line.starts_with(&prefix)) {
                    crate::stubs::said_skipped(file, line);
                }
            });
        }
    });
    let read = std::fs::read_to_string(&file).expect("the file reads");
    let lines: Vec<&str> = read.lines().collect();
    assert_eq!(
        lines.len(),
        written.len(),
        "one line for each, none run together"
    );
    let arrived: BTreeSet<String> = lines.iter().map(|line| (*line).to_owned()).collect();
    assert_eq!(arrived, written, "each line whole");
}

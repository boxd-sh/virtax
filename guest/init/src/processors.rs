use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

const PROCESSORS: &str = "/sys/devices/system/cpu";
const EVERY: Duration = Duration::from_secs(2);

pub async fn online() {
    let mut seen = None;
    loop {
        seen = Some(scan(Path::new(PROCESSORS), seen.as_ref()));
        tokio::time::sleep(EVERY).await;
    }
}

fn present(root: &Path) -> BTreeSet<u32> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return BTreeSet::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            entry
                .file_name()
                .to_str()?
                .strip_prefix("cpu")?
                .parse()
                .ok()
        })
        .collect()
}
#[cfg(not(target_arch = "aarch64"))]
fn scan(root: &Path, seen: Option<&BTreeSet<u32>>) -> BTreeSet<u32> {
    let now = present(root);
    for id in now
        .iter()
        .filter(|id| seen.is_none_or(|seen| !seen.contains(id)))
    {
        let online = root.join(format!("cpu{id}/online"));
        if std::fs::read_to_string(&online).is_ok_and(|state| state.trim() == "0") {
            match std::fs::write(&online, "1") {
                Ok(()) => tracing::info!(processor = id, "a processor came, and is online"),
                Err(error) => {
                    tracing::warn!(processor = id, %error, "cannot bring a processor online")
                }
            }
        }
    }
    now
}

#[cfg(test)]
mod tests {
    use super::*;

    fn processor(root: &Path, id: u32, online: Option<&str>) {
        let directory = root.join(format!("cpu{id}"));
        std::fs::create_dir_all(&directory).unwrap();
        if let Some(online) = online {
            std::fs::write(directory.join("online"), online).unwrap();
        }
    }

    fn online(root: &Path, id: u32) -> String {
        std::fs::read_to_string(root.join(format!("cpu{id}/online"))).unwrap()
    }

    #[cfg(not(target_arch = "aarch64"))]
    #[test]
    fn a_processor_that_comes_is_brought_online_once() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        processor(root, 0, None);
        processor(root, 1, Some("0\n"));
        std::fs::create_dir_all(root.join("cpufreq")).unwrap();
        let seen = scan(root, None);
        assert_eq!(seen, BTreeSet::from([0, 1]));
        assert_eq!(online(root, 1), "1");

        std::fs::write(root.join("cpu1/online"), "0\n").unwrap();
        processor(root, 2, Some("0\n"));
        let seen = scan(root, Some(&seen));
        assert_eq!(online(root, 1), "0\n");
        assert_eq!(online(root, 2), "1");

        std::fs::remove_dir_all(root.join("cpu2")).unwrap();
        let seen = scan(root, Some(&seen));
        processor(root, 2, Some("0\n"));
        scan(root, Some(&seen));
        assert_eq!(online(root, 2), "1");
    }
}

/// On arm64 no ACPI adds a processor: the kernel knows every one the machine
/// may have from its device tree, and the guest module says which of them
/// the machine is to run, a list such as "0-3".
#[cfg(target_arch = "aarch64")]
const GIVEN: &str = "/sys/kernel/virtax/processors";

#[cfg(target_arch = "aarch64")]
fn scan(root: &Path, seen: Option<&BTreeSet<u32>>) -> BTreeSet<u32> {
    follow(root, Path::new(GIVEN), seen)
}

/// Each processor `given` lists is brought online and each other one taken
/// offline, but processor 0, which always runs. Returns the list read, so
/// that what is said of it is said once. With no list (no guest module) or an
/// empty one (a vmm that keeps no processors in the page, whose bits are all
/// zero) nothing changes.
#[cfg(any(target_arch = "aarch64", test))]
fn follow(root: &Path, given: &Path, seen: Option<&BTreeSet<u32>>) -> BTreeSet<u32> {
    let Some(wanted) = std::fs::read_to_string(given)
        .ok()
        .and_then(|list| listed(&list))
        .filter(|wanted| !wanted.is_empty())
    else {
        return BTreeSet::new();
    };
    let told = seen != Some(&wanted);
    if told && !wanted.contains(&0) {
        tracing::warn!(given = ?wanted, "the processors given leave out processor 0, which runs on");
    }
    for id in present(root) {
        let online = root.join(format!("cpu{id}/online"));
        let Ok(state) = std::fs::read_to_string(&online) else {
            continue;
        };
        let (now, wants) = match (state.trim(), wanted.contains(&id) || id == 0) {
            ("0", true) => ("1", "online"),
            ("1", false) => ("0", "offline"),
            _ => continue,
        };
        match std::fs::write(&online, now) {
            Ok(()) => tracing::info!(processor = id, "a processor is {wants}, as given"),
            Err(error) if told => {
                tracing::warn!(processor = id, %error, "cannot take a processor {wants}")
            }
            Err(_) => {}
        }
    }
    wanted
}

/// The processors of a kernel's list ("0-3,6"), or None for words that are
/// not one.
#[cfg(any(target_arch = "aarch64", test))]
fn listed(list: &str) -> Option<BTreeSet<u32>> {
    let mut ids = BTreeSet::new();
    for part in list.trim().split(',').filter(|part| !part.is_empty()) {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        let (first, last): (u32, u32) = (first.parse().ok()?, last.parse().ok()?);
        if first > last {
            return None;
        }
        ids.extend(first..=last);
    }
    Some(ids)
}

#[cfg(test)]
mod given_tests {
    use super::*;

    fn processor(root: &Path, id: u32, online: Option<&str>) {
        let directory = root.join(format!("cpu{id}"));
        std::fs::create_dir_all(&directory).unwrap();
        if let Some(online) = online {
            std::fs::write(directory.join("online"), online).unwrap();
        }
    }

    fn online(root: &Path, id: u32) -> String {
        std::fs::read_to_string(root.join(format!("cpu{id}/online"))).unwrap()
    }

    #[test]
    fn a_list_reads_as_the_kernel_writes_it() {
        assert_eq!(listed("0-3\n"), Some(BTreeSet::from([0, 1, 2, 3])));
        assert_eq!(listed("0,2-3,7"), Some(BTreeSet::from([0, 2, 3, 7])));
        assert_eq!(listed("\n"), Some(BTreeSet::new()));
        assert_eq!(listed("3-1"), None);
        assert_eq!(listed("zero"), None);
    }

    #[test]
    fn the_processors_given_are_online_and_the_others_offline() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("cpu");
        let given = directory.path().join("processors");
        processor(&root, 0, Some("1\n"));
        for id in 1..4 {
            processor(&root, id, Some("0\n"));
        }

        std::fs::write(&given, "0-1\n").unwrap();
        let seen = follow(&root, &given, None);
        assert_eq!(seen, BTreeSet::from([0, 1]));
        assert_eq!(online(&root, 1), "1");
        assert_eq!(online(&root, 2), "0\n");

        std::fs::write(&given, "0-3\n").unwrap();
        let seen = follow(&root, &given, Some(&seen));
        assert_eq!(
            (online(&root, 2), online(&root, 3)),
            ("1".into(), "1".into())
        );

        std::fs::write(&given, "0\n").unwrap();
        follow(&root, &given, Some(&seen));
        for id in 1..4 {
            assert_eq!(online(&root, id), "0");
        }
    }

    #[test]
    fn processor_0_runs_on_and_no_list_changes_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("cpu");
        let given = directory.path().join("processors");
        processor(&root, 0, Some("1\n"));
        processor(&root, 1, Some("0\n"));

        std::fs::write(&given, "1\n").unwrap();
        follow(&root, &given, None);
        assert_eq!(online(&root, 0), "1\n");
        assert_eq!(online(&root, 1), "1");

        std::fs::write(root.join("cpu1/online"), "1\n").unwrap();
        std::fs::write(&given, "\n").unwrap();
        assert_eq!(follow(&root, &given, None), BTreeSet::new());
        assert_eq!(online(&root, 1), "1\n");

        std::fs::remove_file(&given).unwrap();
        assert_eq!(follow(&root, &given, None), BTreeSet::new());
        assert_eq!(online(&root, 1), "1\n");
    }
}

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

//! Whether a worker's host has the room its machines write in
//! (installer:enoughDisk): what is free of the file system the worker keeps
//! its layers on, against what a worker keeps free of it
//! ([`virtax_program::kept_free`], the storage server's own figure), and what a
//! file pool on the same file system may still take of it.

use crate::ssh::shell_quote;
use crate::up::shown;

/// What a worker's host said of the file system its layers are on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiskLook {
    free: u64,
    total: u64,
    pools: Vec<PoolLook>,
}

/// A file pool of the worker's, as its host said it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PoolLook {
    file: String,
    /// Whether the pool file is on the file system the layers are on.
    same: bool,
    /// What the pool file may still take of it: its size less what it holds.
    grows: u64,
}

/// The host's look, a part of the worker's preflight: the nearest directory of
/// `layers` that is there (a first install makes it), its file system's free
/// room and size as statvfs says them (what a user may take, in fundamental
/// blocks, as the storage server reads them), and for each file pool of
/// `pools` (its file and its size) whether it is on that file system and how
/// much more it may take of it. A look that cannot be made says nothing.
pub(crate) fn disk_check(layers: &str, pools: &[(&str, u64)]) -> String {
    let mut script = format!(
        r#"layers={layers}
nearest() {{ sudo -n sh -c 'dir=$1; while [ ! -d "$dir" ]; do dir=$(dirname "$dir"); done; printf "%s\n" "$dir"' sh "$1"; }}
pool_look() {{
    dir=$(nearest "$(dirname "$1")") || return 0
    same=0
    [ "$(sudo -n stat -c %d "$dir" 2>/dev/null)" != "$device" ] || same=1
    held=0
    if sudo -n test -e "$1"; then
        held=$(sudo -n stat -c '%b %B' "$1" 2>/dev/null | awk '{{ print $1 * $2 }}') || held=0
    fi
    grows=0
    [ "$2" -le "${{held:-0}}" ] || grows=$(( $2 - ${{held:-0}} ))
    echo "pool $same $grows $1"
}}
if dir=$(nearest "$layers") && seen=$(sudo -n stat -f -c '%a %S %b' "$dir" 2>/dev/null) && device=$(sudo -n stat -c %d "$dir" 2>/dev/null); then
    set -- $seen
    echo "disk $(( $1 * $2 )) $(( $3 * $2 ))"
"#,
        layers = shell_quote(layers)
    );
    for (file, size) in pools {
        script.push_str(&format!("    pool_look {} {size}\n", shell_quote(file)));
    }
    script.push_str("fi\n");
    script
}

/// A size under `kept`, shown so that it never reads as `kept` itself:
/// rounded down, to the MiB when it is within a GiB of it, else to the tenth
/// of a GiB.
fn shown_under(bytes: u64, kept: u64) -> String {
    const MIB: u64 = 1 << 20;
    const GIB: u64 = 1 << 30;
    if bytes >= kept || bytes < GIB {
        return shown(bytes);
    }
    if kept - bytes < GIB {
        return format!("{} MiB", bytes / MIB);
    }
    let tenths = bytes * 10 / GIB;
    match tenths % 10 {
        0 => format!("{} GiB", tenths / 10),
        tenth => format!("{}.{tenth} GiB", tenths / 10),
    }
}

/// What the host's look said, from the preflight's output; none when it said
/// nothing of the file system.
pub(crate) fn disk_look(said: &str) -> Option<DiskLook> {
    let (free, total) = said.lines().rev().find_map(|line| {
        let mut words = line.strip_prefix("disk ")?.split_whitespace();
        Some((words.next()?.parse().ok()?, words.next()?.parse().ok()?))
    })?;
    let pools = said
        .lines()
        .filter_map(|line| {
            let (same, rest) = line.strip_prefix("pool ")?.split_once(' ')?;
            let (grows, file) = rest.split_once(' ')?;
            Some(PoolLook {
                file: file.to_owned(),
                same: same == "1",
                grows: grows.parse().ok()?,
            })
        })
        .collect();
    Some(DiskLook { free, total, pools })
}

/// What a worker's host is told of its room: a refusal when this run installs
/// the worker (`installs`) and it has less free than a worker keeps; when the
/// worker runs already, words that its machines' writes wait now, and the run
/// goes on; and when a file pool on the same file system may grow past it,
/// words that once it has, the writes wait.
pub(crate) fn disk_judged(
    worker: &str,
    layers: &str,
    look: &DiskLook,
    installs: bool,
) -> (Option<String>, Vec<String>) {
    let kept = virtax_program::kept_free::kept_free(look.total);
    if look.free < kept {
        let free = shown_under(look.free, kept);
        return match installs {
            true => (
                Some(format!(
                    "worker '{worker}' keeps its layers in {layers}, on a file system with {free} free of {}, and a worker keeps {} of it free: under that, its machines' writes wait for room and do not go on. Free room on it, or give storage.local a file system with more",
                    shown(look.total),
                    shown(kept)
                )),
                Vec::new(),
            ),
            false => (
                None,
                vec![format!(
                    "worker '{worker}' has {free} free where it keeps its layers ({layers}), under the {} it keeps free: its machines' writes wait for room now",
                    shown(kept)
                )],
            ),
        };
    }
    let said = look
        .pools
        .iter()
        .filter(|pool| pool.same && look.free.saturating_sub(pool.grows) < kept)
        .map(|pool| {
            format!(
                "worker '{worker}''s pool file {}, on the same file system as its layers, may still grow by {}, which would leave {} of the {} the worker keeps free: once it has grown, its machines' writes wait for room",
                pool.file,
                shown(pool.grows),
                shown_under(look.free.saturating_sub(pool.grows), kept),
                shown(kept)
            )
        })
        .collect();
    (None, said)
}

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::Write as _;
use std::net::Ipv4Addr;
use std::process::{Command, Stdio};

use tracing::debug;

/// Whether this process has said that the host's kernel refused the table
/// that keeps it from answering its machines' connections: said once.
static UNLOADED_SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
thread_local! {
    /// The program a test runs as nft, on its own thread.
    pub(crate) static NFT: std::cell::RefCell<Option<std::path::PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// The nft program: a test's own on its thread, else nft.
fn program() -> Command {
    #[cfg(test)]
    if let Some(program) = NFT.with(|nft| nft.borrow().clone()) {
        return Command::new(program);
    }
    Command::new("nft")
}

use crate::{CardName, Error};

const TABLE: &str = "ip virtax-net";
const UNANSWERED: &str = "ip virtax-unanswered";

/// Writes the outside card's table, then the table that keeps the host from
/// answering its machines' connections, apart: a kernel that refuses the
/// second (one without nft_socket) has the first all the same, and its
/// machines their way out. Says whether the second is on the host.
pub(crate) fn keep(outside: &crate::Outside) -> Result<bool, Error> {
    translating(outside)?;
    let unanswered = unanswered(outside);
    if let Err(error) = nft(&unanswered) {
        if !UNLOADED_SAID.swap(true, std::sync::atomic::Ordering::SeqCst) {
            tracing::error!(
                card = %outside.card,
                %error,
                "the host's kernel refuses the table that keeps it from answering its machines' connections (it lacks nft_socket or nf_socket_ipv4): the host may answer a machine's connection to the outside with a reset after a boot; machines reach the outside all the same"
            );
        }
        not_kept_for_boot(&outside.kept_for_boot);
        return Ok(false);
    }
    if let Err(error) = kept_for_boot(&outside.kept_for_boot, &unanswered) {
        tracing::warn!(%error, "the table that keeps the host from answering its machines' connections is on the host but not kept for its boot: after a boot the host may answer one with a reset until the worker is back");
    }
    Ok(true)
}

/// Takes away what was kept for the host's boot, so that the boot loads
/// nothing a kernel would refuse.
fn not_kept_for_boot(path: &std::path::Path) {
    if let Err(error) = std::fs::remove_file(path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(path = %path.display(), %error, "what was kept for the host's boot cannot be taken away");
    }
}

fn translating(outside: &crate::Outside) -> Result<(), Error> {
    let card = &outside.card;
    // nft maps ports only after a transport is matched: TCP and UDP take
    // their source ports from the span, the rest is translated plainly.
    let within = match &outside.source_ports {
        Some(ports) => format!(
            "add rule {TABLE} out oifname \"{card}\" ip saddr @nets meta l4proto {{ tcp, udp }} masquerade to :{}-{}\n",
            ports.start(),
            ports.end()
        ),
        None => String::new(),
    };
    nft(&format!(
        "table {TABLE} {{\n\
         \tset nets {{ type ipv4_addr; }}\n\
         \tchain out {{ type nat hook postrouting priority srcnat; policy accept; }}\n\
         }}\n\
         flush chain {TABLE} out\n\
         {within}\
         add rule {TABLE} out oifname \"{card}\" ip saddr @nets masquerade\n"
    ))
}

pub(crate) fn translate(addresses: impl IntoIterator<Item = Ipv4Addr>) -> Result<(), Error> {
    let mut ruleset = format!("flush set {TABLE} nets\n");
    let mut elements = String::new();
    for address in addresses {
        let separator = if elements.is_empty() { "" } else { ", " };
        write!(elements, "{separator}{address}").map_err(|_| Error::Nft(String::new()))?;
    }
    if !elements.is_empty() {
        writeln!(ruleset, "add element {TABLE} nets {{ {elements} }}")
            .map_err(|_| Error::Nft(String::new()))?;
    }
    nft(&ruleset)
}

pub(crate) fn remove(outside: &crate::Outside) -> Result<(), Error> {
    nft(&format!(
        "table {TABLE} {{}}\ndelete table {TABLE}\ntable {UNANSWERED} {{}}\ndelete table {UNANSWERED}\n"
    ))?;
    match std::fs::remove_file(&outside.kept_for_boot) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(Error::File {
            action: "removing",
            path: outside.kept_for_boot.clone(),
            source: error,
        }),
        _ => Ok(()),
    }
}

/// The table that keeps the host from answering, with a reset, for a
/// connection that is a machine's: one that leaves by the outside card under
/// the host's address, and whose translation the host may not have, as after
/// a boot. A TCP segment that arrives by the card and opens nothing (no SYN),
/// resets nothing, is of no connection the host tracks and that no socket of
/// the host's would take, listening or connected, is dropped, so that its
/// sender sends it again, by which time the machine may have sent again and
/// the translation be back. Whatever a socket of the host's would take is
/// answered as before: a caller's old session to a listener of the host's is
/// reset, as it always was. Nothing addressed to a public port is dropped:
/// on a single node, where the public ports are on the card's address, only
/// what is for a port of the span the machines' connections take theirs from
/// is; elsewhere, nothing addressed to a block of the cluster's ranges.
pub(crate) fn unanswered(outside: &crate::Outside) -> String {
    let card = &outside.card;
    let (public, which) = match (&outside.source_ports, outside.public.as_slice()) {
        (Some(ports), _) => (
            String::new(),
            format!(
                "\t\ttcp dport != {}-{} accept\n",
                ports.start(),
                ports.end()
            ),
        ),
        (None, []) => (String::new(), String::new()),
        (None, blocks) => {
            let blocks: Vec<String> = blocks.iter().map(ToString::to_string).collect();
            (
                format!(
                    "\tset public {{\n\t\ttype ipv4_addr; flags interval;\n\t\telements = {{ {} }}\n\t}}\n",
                    blocks.join(", ")
                ),
                "\t\tip daddr @public accept\n".to_owned(),
            )
        }
    };
    format!(
        "table {UNANSWERED} {{}}\n\
         delete table {UNANSWERED}\n\
         table {UNANSWERED} {{\n\
         {public}\
         \tchain in {{\n\
         \t\ttype filter hook input priority filter; policy accept;\n\
         \t\tiifname != \"{card}\" accept\n\
         \t\tct state != {{ new, invalid, untracked }} accept\n\
         \t\tmeta l4proto != tcp accept\n\
         \t\ttcp flags & (syn | rst) != 0 accept\n\
         {which}\
         \t\tsocket transparent {{ 0, 1 }} accept\n\
         \t\tdrop\n\
         \t}}\n\
         }}\n"
    )
}

/// Writes `ruleset` where the host loads it as it boots, whole or not at all.
fn kept_for_boot(path: &std::path::Path, ruleset: &str) -> Result<(), Error> {
    let failed = |action: &'static str| {
        move |source| Error::File {
            action,
            path: path.to_owned(),
            source,
        }
    };
    if std::fs::read_to_string(path).is_ok_and(|kept| kept == ruleset) {
        return Ok(());
    }
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory).map_err(failed("making"))?;
    }
    let mut written = path.as_os_str().to_owned();
    written.push(".new");
    let written = std::path::PathBuf::from(written);
    std::fs::write(&written, ruleset).map_err(failed("writing"))?;
    std::fs::rename(&written, path).map_err(failed("renaming"))
}

/// Whether the host has the worker's table as it was last written: the rule
/// that translates what leaves by `card`, and the set holding `nets` and no
/// other; and, when it was loaded (`unanswered`), the table that keeps the
/// host from answering its machines' connections. Something else on the host
/// may have wiped them (a flush of every rule); then false is said.
pub(crate) fn holds(
    card: &CardName,
    nets: &BTreeSet<Ipv4Addr>,
    unanswered: bool,
) -> Result<bool, Error> {
    let listed = program()
        .args(["-n", "list", "table", "ip", "virtax-net"])
        .output()
        .map_err(|error| Error::Nft(error.to_string()))?;
    if !listed.status.success() {
        return Ok(false);
    }
    let text = String::from_utf8_lossy(&listed.stdout);
    let rule = text.contains(&format!("oifname \"{card}\"")) && text.contains("@nets masquerade");
    if !unanswered {
        return Ok(rule && elements(&text) == *nets);
    }
    let listed = program()
        .args(["-n", "list", "table", "ip", "virtax-unanswered"])
        .output()
        .map_err(|error| Error::Nft(error.to_string()))?;
    let unanswered = listed.status.success()
        && String::from_utf8_lossy(&listed.stdout).contains(&format!("iifname != \"{card}\""));
    Ok(rule && unanswered && elements(&text) == *nets)
}

/// The addresses nft lists in the set's elements.
fn elements(listed: &str) -> BTreeSet<Ipv4Addr> {
    let Some((_, after)) = listed.split_once("elements = {") else {
        return BTreeSet::new();
    };
    let inside = after.split_once('}').map_or(after, |(inside, _)| inside);
    inside
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter_map(|word| word.parse().ok())
        .collect()
}

pub(crate) fn nft(ruleset: &str) -> Result<(), Error> {
    let failed = |error: std::io::Error| Error::Nft(error.to_string());
    let mut child = program()
        .args(["-f", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(failed)?;
    child
        .stdin
        .take()
        .ok_or_else(|| Error::Nft("nft took no input".to_owned()))?
        .write_all(ruleset.as_bytes())
        .map_err(failed)?;
    let output = child.wait_with_output().map_err(failed)?;
    if !output.status.success() {
        return Err(Error::Nft(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    debug!(
        lines = ruleset.lines().count(),
        "nftables brought up to date"
    );
    Ok(())
}

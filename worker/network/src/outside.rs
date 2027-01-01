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
/// The counter of what the outside card's table drops untranslated.
const UNTRANSLATED: &str = "untranslated";
/// The chain that drops it, after srcnat.
const OUTWARD: &str = "outward";
/// The chains of earlier builds of the table, taken away when there.
const EARLIER: [&str; 2] = ["leaving", "untranslating"];
const UNANSWERED_AT_THE_EDGE: &str = "ip virtax-unanswered-edge";

/// Writes the outside card's table, then the table that keeps the host from
/// answering its machines' connections, apart: a kernel that refuses the
/// second (one without nft_socket) has the first all the same, and its
/// machines their way out. Says whether the second is on the host.
pub(crate) fn keep(outside: &crate::Outside) -> Result<bool, Error> {
    translating(outside)?;
    Ok(loaded(&unanswered(outside), &outside.kept_for_boot))
}

/// Loads `ruleset`, a table that keeps the host from answering connections
/// that are not its own, and keeps it at `kept` for the host's boot. A kernel
/// that refuses it (one without nft_socket) is said once, loudly, and nothing
/// is kept for its boot to refuse again. Says whether the host took it.
fn loaded(ruleset: &str, kept: &std::path::Path) -> bool {
    if let Err(error) = nft(ruleset) {
        if !UNLOADED_SAID.swap(true, std::sync::atomic::Ordering::SeqCst) {
            tracing::error!(
                %error,
                "the host's kernel refuses the table that keeps it from answering connections that are not its own (it lacks nft_socket or nf_socket_ipv4): after a boot the host may answer a machine's connection with a reset; everything else goes on as it does"
            );
        }
        not_kept_for_boot(kept);
        return false;
    }
    if let Err(error) = kept_for_boot(kept, ruleset) {
        tracing::warn!(%error, "the table that keeps the host from answering connections that are not its own is on the host but not kept for its boot: after a boot the host may answer one with a reset until the program is back");
    }
    true
}

/// On an ingress node's host, the table that keeps it from answering, with a
/// reset, a caller's segment for a public port that the ingress node's
/// programs do not carry yet, as at a boot before virtax-ingress runs: a TCP
/// segment by one of the edge `cards`, for an address of `public`, that opens
/// nothing, resets nothing, is of no connection the host tracks and that no
/// socket of the host's would take, is dropped, and the caller sends it again
/// to the programs once they carry it. Whatever a listener of the host's
/// would take (the ingress node's own, on 80, 443 or its DNS) is answered as
/// before. Kept at `kept` for the host's boot. Says whether the host took it;
/// with no address there is nothing to keep, and none is.
pub fn keep_unanswered_at_the_edge(
    cards: &[CardName],
    public: &[crate::Block],
    kept: &std::path::Path,
) -> bool {
    if cards.is_empty() || public.is_empty() {
        let _ = nft(&format!(
            "table {UNANSWERED_AT_THE_EDGE} {{}}\ndelete table {UNANSWERED_AT_THE_EDGE}\n"
        ));
        not_kept_for_boot(kept);
        return false;
    }
    loaded(&unanswered_at_the_edge(cards, public), kept)
}

pub(crate) fn unanswered_at_the_edge(cards: &[CardName], public: &[crate::Block]) -> String {
    let cards: Vec<String> = cards.iter().map(|card| format!("\"{card}\"")).collect();
    let blocks: Vec<String> = public.iter().map(ToString::to_string).collect();
    format!(
        "table {UNANSWERED_AT_THE_EDGE} {{}}\n\
         delete table {UNANSWERED_AT_THE_EDGE}\n\
         table {UNANSWERED_AT_THE_EDGE} {{\n\
         \tset public {{\n\t\ttype ipv4_addr; flags interval;\n\t\telements = {{ {blocks} }}\n\t}}\n\
         \tchain in {{\n\
         \t\ttype filter hook input priority filter; policy accept;\n\
         \t\tiifname != {{ {cards} }} accept\n\
         \t\tct state != {{ new, invalid, untracked }} accept\n\
         \t\tmeta l4proto != tcp accept\n\
         \t\ttcp flags & (syn | rst) != 0 accept\n\
         \t\tip daddr != @public accept\n\
         \t\tsocket transparent {{ 0, 1 }} accept\n\
         \t\tdrop\n\
         \t}}\n\
         }}\n",
        blocks = blocks.join(", "),
        cards = cards.join(", "),
    )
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
    let earlier: String = ["add chain", "flush chain", "delete chain"]
        .iter()
        .flat_map(|verb| {
            EARLIER
                .iter()
                .map(move |chain| format!("{verb} {TABLE} {chain}\n"))
        })
        .collect();
    // Whatever of a machine's connection would leave by the card under the
    // machine's own address is dropped there, and counted: after srcnat,
    // every packet the host's tracking translates has the card's address,
    // so one still under a machine's was left untranslated, whatever its
    // state (one the tracking takes as invalid, as a late retransmit can
    // be, or one of a connection whose translation was not made at its
    // first packet). The card is tested first: a packet that does not
    // leave by it meets one interface compare, never the tracking's state.
    // Its chain has a name no earlier build gave a chain: nft moves no base
    // chain to another hook, so a chain of an earlier build of another
    // hook would refuse the whole table. The chains of earlier builds
    // (`leaving` on the forward hook, and `untranslating`) are taken away
    // in the same transaction, whether they are there or not: declared
    // with no hook (nothing when there), emptied, then deleted.
    nft(&format!(
        "table {TABLE} {{\n\
         \tset nets {{ type ipv4_addr; }}\n\
         \tcounter {UNTRANSLATED} {{ }}\n\
         \tchain out {{ type nat hook postrouting priority srcnat; policy accept; }}\n\
         \tchain {OUTWARD} {{ type filter hook postrouting priority srcnat + 1; policy accept; }}\n\
         }}\n\
         {earlier}\
         flush chain {TABLE} out\n\
         flush chain {TABLE} {OUTWARD}\n\
         add rule {TABLE} {OUTWARD} oifname \"{card}\" ip saddr @nets counter name {UNTRANSLATED} drop\n\
         {within}\
         add rule {TABLE} out oifname \"{card}\" ip saddr @nets masquerade\n"
    ))
}

/// How many segments of machines' connections the host's tracking would not
/// translate were dropped before the outside card, since the table was made;
/// none when it cannot be read (no table, or no nft).
pub(crate) fn untranslated() -> Option<u64> {
    let listed = program()
        .args(["list", "counter", "ip", "virtax-net", UNTRANSLATED])
        .output()
        .ok()?;
    if !listed.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&listed.stdout);
    text.split_whitespace()
        .skip_while(|word| *word != "packets")
        .nth(1)
        .and_then(|count| count.parse().ok())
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
/// reset, as it always was. On a single node, where the public ports are on
/// the card's address: what is for a port of the span the machines'
/// connections take theirs from, or for one of its public ports before the
/// single node's programs carry them, as at a boot. Elsewhere nothing
/// addressed to a block of the cluster's ranges: an ingress node's own table
/// keeps those.
pub(crate) fn unanswered(outside: &crate::Outside) -> String {
    let card = &outside.card;
    let (public, which) = match (&outside.source_ports, outside.public.as_slice()) {
        (Some(ports), _) => {
            let spans: Vec<String> = std::iter::once(ports)
                .chain(&outside.public_ports)
                .map(|span| format!("{}-{}", span.start(), span.end()))
                .collect();
            (
                String::new(),
                format!("\t\ttcp dport != {{ {} }} accept\n", spans.join(", ")),
            )
        }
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
    let rule = text.contains(&format!("oifname \"{card}\""))
        && text.contains("@nets masquerade")
        && text.contains("hook postrouting priority 101")
        && text.contains("@nets counter name");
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

/// The addresses the set of the outside card's table holds on the host now;
/// none when it cannot be read (no table, or no nft).
pub(crate) fn listed() -> Option<BTreeSet<Ipv4Addr>> {
    let listed = program()
        .args(["-n", "list", "set", "ip", "virtax-net", "nets"])
        .output()
        .ok()?;
    listed
        .status
        .success()
        .then(|| elements(&String::from_utf8_lossy(&listed.stdout)))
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

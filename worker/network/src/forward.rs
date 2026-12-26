//! Whether the host's own rules let what machines send out through its
//! forward path: read only, from the rules' text, and said in the log once,
//! and again only once what is read changes. The worker changes no rule of
//! the host's.

use std::net::Ipv4Addr;
use std::sync::Mutex;

use crate::Block;

/// A chain of the host's on the forward path that drops what machines send
/// out: one that drops by default, in a table where no rule names an
/// address block that holds the machines'.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dropping {
    /// The chain, as its rules name it: `table ip filter, chain FORWARD`.
    pub chain: String,
    /// The chain to give the lines in: Docker's own for the host's rules
    /// when the host has it, since Docker keeps what is put there.
    pub into: &'static str,
}

/// What the host's rules do to what machines of `machines` send out, read
/// from `nft list ruleset` and from `iptables-legacy -S` where the host has
/// one: the first chain of the host's that drops it, if one does. A guess
/// from the rules' text: it sees what drops by default and is let through by
/// no rule that names the machines' block, so its silence promises nothing.
pub fn dropping(nft: Option<&str>, legacy: Option<&str>, machines: Block) -> Option<Dropping> {
    nft.and_then(|ruleset| in_nft(ruleset, machines))
        .or_else(|| legacy.and_then(|rules| in_legacy(rules, machines)))
}

fn in_nft(ruleset: &str, machines: Block) -> Option<Dropping> {
    let mut tables = ruleset
        .split("\ntable ")
        .map(|table| table.trim_start_matches("table "));
    tables.find_map(|table| {
        let (name, body) = table.split_once('{')?;
        let name = name.trim();
        if name
            .split_whitespace()
            .nth(1)
            .is_some_and(|own| own.starts_with("virtax"))
        {
            return None;
        }
        let chain = body.split("chain ").skip(1).find_map(|chain| {
            let (chain_name, rules) = chain.split_once('{')?;
            // A base chain says its hook and its policy on its first line.
            let header = rules.lines().map(str::trim).find(|line| !line.is_empty())?;
            let forward = header.contains("hook forward") && header.contains("policy drop");
            forward.then(|| chain_name.trim().to_owned())
        })?;
        if names_the_machines(body, machines) {
            return None;
        }
        Some(Dropping {
            chain: format!("table {name}, chain {chain}"),
            into: into(body.contains("chain DOCKER-USER")),
        })
    })
}

fn in_legacy(rules: &str, machines: Block) -> Option<Dropping> {
    let drops = rules.lines().any(|line| line.trim() == "-P FORWARD DROP");
    (drops && !names_the_machines(rules, machines)).then(|| Dropping {
        chain: String::from("iptables-legacy, chain FORWARD"),
        into: into(rules.lines().any(|line| line.trim() == "-N DOCKER-USER")),
    })
}

const fn into(docker: bool) -> &'static str {
    match docker {
        true => "DOCKER-USER",
        false => "FORWARD",
    }
}

/// Whether any address or block written in `rules` holds every address of
/// `machines`, as a rule that lets them through names them.
fn names_the_machines(rules: &str, machines: Block) -> bool {
    rules
        .split(|character: char| {
            !(character.is_ascii_digit() || character == '.' || character == '/')
        })
        .filter_map(|word| {
            let (address, prefix) = word.split_once('/').unwrap_or((word, "32"));
            let address: Ipv4Addr = address.parse().ok()?;
            Block::new(address, prefix.parse().ok()?).ok()
        })
        .any(|block| block.prefix() <= machines.prefix() && block.contains(machines.address()))
}

/// The lines that let machines of `machines` through `dropping`, in
/// iptables' own words.
pub fn lines(dropping: &Dropping, machines: Block) -> String {
    let into = dropping.into;
    format!(
        "iptables -I {into} -s {machines} -j ACCEPT; iptables -I {into} -d {machines} -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT"
    )
}

/// What was last said of the host's forward path: said again only once it
/// changes.
pub(crate) struct Said(Mutex<Option<Option<Dropping>>>);

impl Said {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(None))
    }
}

/// What this worker last said of its host's forward path.
static SAID: Said = Said::new();

/// What the host's rules, read now, do to what machines of `machines` send
/// out: `nft list ruleset`, and `iptables-legacy -S` where the host has it,
/// both read only. Called with no lock of the network's held.
pub fn forward_path(machines: Block) -> Option<Dropping> {
    let read = |program: &str, arguments: &[&str]| {
        std::process::Command::new(program)
            .args(arguments)
            .stderr(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let nft = read("nft", &["list", "ruleset"]);
    let legacy = read("iptables-legacy", &["-S"]);
    dropping(nft.as_deref(), legacy.as_deref(), machines)
}

/// Reads the host's rules and says, once and again only after a change,
/// whether they drop what machines of `machines` send out.
pub fn look_at_the_forward_path(machines: Block) {
    say(&SAID, forward_path(machines), machines);
}

/// Says `now` of the host's forward path, unless it is what was last said:
/// a chain that drops, or that none does any more after one did. Whether
/// it said anything.
pub(crate) fn say(said: &Said, now: Option<Dropping>, machines: Block) -> bool {
    let mut said = said
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if said.as_ref() == Some(&now) {
        return false;
    }
    let spoke = match &now {
        Some(dropping) => {
            tracing::warn!(
                chain = %dropping.chain,
                "the host's own rules drop what machines send out: a chain of the host's on the forward path drops by default and lets nothing of the machines' block ({machines}) through, as Docker or ufw leaves it, so machines reach nothing outside; the worker changes no rule of the host's; let them through: {}. Rules added so are gone at the host's next start unless kept (iptables-persistent, or the firewall's own files)",
                lines(dropping, machines)
            );
            true
        }
        None if said.as_ref().is_some_and(Option::is_some) => {
            tracing::info!("the host's own rules no longer drop what machines send out");
            true
        }
        None => false,
    };
    *said = Some(now);
    spoke
}

#[cfg(test)]
#[path = "forward_tests.rs"]
mod tests;

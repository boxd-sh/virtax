//! Applies a raise of the rules to TO (4 unless given) to the state kept in
//! a COPY of a node's state.sqlite, in memory only, and says what the raise
//! came to and which parts of the state it changed: expected, "rules" and
//! nothing else. The file is opened read-only and never written.
//!
//! cargo run --release -p virtax-cluster --example raise_copy -- COPY_OF_STATE_SQLITE [TO]

#![allow(
    deprecated,
    reason = "a tool that compares two agreed states read from files, field by field"
)]

use virtax_cluster::apply::{Outcome, apply_to};
use virtax_cluster::proto::{Change, RaiseRules, change};
use virtax_cluster::state::State;

fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let Some(path) = args.next() else {
        return Err(std::io::Error::other(
            "raise_copy COPY_OF_STATE_SQLITE [TO]",
        ));
    };
    let to: u32 = args
        .next()
        .map(|to| to.parse().map_err(std::io::Error::other))
        .transpose()?
        .unwrap_or(4);
    let connection =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(std::io::Error::other)?;
    let bytes: Vec<u8> = connection
        .query_row("SELECT state FROM kept", [], |row| row.get(0))
        .map_err(std::io::Error::other)?;
    let before = State::decode(&bytes).map_err(std::io::Error::other)?;
    let mut after = before.clone();
    let outcome = apply_to(
        &mut after,
        Change {
            change: Some(change::Change::RaiseRules(RaiseRules { to })),
        },
    );
    match &outcome {
        Outcome::Done(_) => println!(
            "raised from {} to {}",
            virtax_cluster::rules_of(&before),
            virtax_cluster::rules_of(&after)
        ),
        Outcome::Refused(refusal) => println!("refused: {}", refusal.reason),
    }
    let mut differ = Vec::new();
    macro_rules! part {
        ($($name:ident),*) => { $( if before.$name != after.$name { differ.push(stringify!($name)); } )* };
    }
    part!(
        rules,
        members,
        machines,
        networks,
        disks,
        points,
        ranges,
        ports,
        gateways,
        hosts,
        zones,
        certificates,
        own_names,
        stores,
        keys,
        challenges,
        volumes,
        layers,
        taken,
        regions,
        sessions,
        attempts,
        pairings,
        making,
        images,
        image_names,
        listeners,
        control_builds,
        control_applies,
        reported,
        carried,
        point_on,
        credentials,
        pools,
        pool_sizes,
        called_off,
        asked_on
    );
    differ.extend(before.differing_tables(&after));
    let mut rest = after.clone();
    rest.rules = before.rules;
    let only_rules = rest == before;
    println!(
        "changed: {}{}",
        if differ.is_empty() {
            String::from("nothing")
        } else {
            differ.join(", ")
        },
        if only_rules {
            ""
        } else {
            " (more than the rules)"
        }
    );
    if !matches!(outcome, Outcome::Done(_)) || !only_rules {
        std::process::exit(1);
    }
    Ok(())
}

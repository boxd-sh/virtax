//! Whether two states written by the `replay` example are the same, decoded:
//! every list in the same order and every map with the same content. Prints
//! "same" and exits 0, or names the parts that differ and exits 1.
//!
//! cargo run --release -p virtax-cluster --example same -- A B

#![allow(
    deprecated,
    reason = "a tool that compares two agreed states read from files, field by field"
)]

use virtax_cluster::state::{
    Accounts, Certificates, Credentials, Hosts, Keys, Regions, State, Stores, Zones,
};

fn read(path: &str) -> std::io::Result<State> {
    State::decode(&std::fs::read(path)?).map_err(std::io::Error::other)
}

fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let (Some(a), Some(b)) = (args.next(), args.next()) else {
        return Err(std::io::Error::other("same A B"));
    };
    let differ = differing(&read(&a)?, &read(&b)?);
    if differ.is_empty() {
        println!("same");
        return Ok(());
    }
    println!("different: {}", differ.join(", "));
    std::process::exit(1);
}

/// The parts in which `a` and `b` differ, by field; none when they are the
/// same state, its tables included. Two states that differ in no part the
/// list below names are told apart by their written fields, so a field the
/// list misses still reads as different.
fn differing(a: &State, b: &State) -> Vec<&'static str> {
    differing_by(a, b, listed)
}

fn differing_by(
    a: &State,
    b: &State,
    listed: fn(&State, &State) -> Vec<&'static str>,
) -> Vec<&'static str> {
    if a == b {
        return Vec::new();
    }
    let differ = listed(a, b);
    if !differ.is_empty() {
        return differ;
    }
    let written = by_field(a, b);
    if !written.is_empty() {
        return written;
    }
    vec!["a part not listed"]
}

/// The fields whose records differ in `a` and `b` written out, each field's
/// records taken in sorted order, as a map's entries come in no set one.
fn by_field(a: &State, b: &State) -> Vec<&'static str> {
    use std::collections::BTreeMap;
    let records = |state: &State| {
        let whole = state.encode();
        let mut fields: BTreeMap<u32, Vec<Vec<u8>>> = BTreeMap::new();
        let mut left = whole.as_slice();
        while !left.is_empty() {
            let before = left;
            let Ok((number, wire)) = prost::encoding::decode_key(&mut left) else {
                break;
            };
            if prost::encoding::skip_field(wire, number, &mut left, Default::default()).is_err() {
                break;
            }
            fields
                .entry(number)
                .or_default()
                .push(before[..before.len() - left.len()].to_vec());
        }
        for records in fields.values_mut() {
            records.sort();
        }
        fields
    };
    let (a, b) = (records(a), records(b));
    virtax_cluster::proto::STATE_FIELDS
        .iter()
        .filter(|(_, number)| a.get(number) != b.get(number))
        .map(|(name, _)| *name)
        .collect()
}

fn listed(a: &State, b: &State) -> Vec<&'static str> {
    let mut differ = Vec::new();
    macro_rules! part {
        ($($name:ident),*) => { $( if a.$name != b.$name { differ.push(stringify!($name)); } )* };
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
        own_names,
        challenges,
        volumes,
        segments,
        layers,
        taken,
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
        pools,
        pool_sizes,
        called_off,
        asked_on
    );
    if a.table::<Hosts>() != b.table::<Hosts>() {
        differ.push("hosts");
    }
    if a.table::<Zones>() != b.table::<Zones>() {
        differ.push("zones");
    }
    if a.table::<Certificates>() != b.table::<Certificates>() {
        differ.push("certificates");
    }
    if a.table::<Stores>() != b.table::<Stores>() {
        differ.push("stores");
    }
    if a.table::<Keys>() != b.table::<Keys>() {
        differ.push("keys");
    }
    if a.table::<Accounts>() != b.table::<Accounts>() {
        differ.push("accounts");
    }
    if a.table::<Regions>() != b.table::<Regions>() {
        differ.push("regions");
    }
    if a.table::<Credentials>() != b.table::<Credentials>() {
        differ.push("credentials");
    }
    differ
}

#[cfg(test)]
mod tests {
    use virtax_cluster::proto;
    use virtax_cluster::state::{Accounts, State};

    fn with(issuer: &str) -> State {
        let mut state = State::from(proto::State {
            rules: 4,
            ..Default::default()
        });
        let Ok(_) = state.put::<Accounts>(proto::AcmeAccount {
            issuer: issuer.into(),
            directory: String::from("https://x.example/dir"),
            credentials: vec![1],
        });
        State::decode(&state.encode()).expect("read back")
    }

    #[test]
    fn two_states_that_differ_in_their_accounts_alone_are_different() {
        assert_eq!(
            super::differing(&with("le"), &with("le")),
            Vec::<&str>::new()
        );
        assert_eq!(super::differing(&with("le"), &with("zs")), ["accounts"]);
    }

    #[test]
    fn two_states_differing_in_a_part_the_list_misses_are_still_different() {
        let a = with("le");
        let mut b = with("le");
        b.rules = 5;
        let nothing = |_: &State, _: &State| Vec::new();
        assert_eq!(super::differing_by(&a, &b, nothing), ["rules"]);
        assert_eq!(super::differing_by(&a, &a, nothing), Vec::<&str>::new());
    }

    #[test]
    fn a_state_is_read_with_its_accounts() {
        let path = std::env::temp_dir().join(format!("same-{}.state", std::process::id()));
        std::fs::write(&path, with("le").encode()).expect("written");
        let read = super::read(path.to_str().expect("a path")).expect("read");
        std::fs::remove_file(&path).expect("removed");
        assert_eq!(read.table::<Accounts>().len(), 1);
    }
}

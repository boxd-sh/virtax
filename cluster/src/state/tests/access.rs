//! The sessions, sign-ins, pairings, challenges and own names held as
//! tables, through the changes that write them: after every change each index agrees with a scan, what the
//! change touched turns a copy of the rows before into the rows after, a
//! copy taken before the change is left as it was, and every read that
//! became a key or index read finds the row the walk of the list found.

use std::collections::BTreeMap;

use crate::apply::Outcome;
use crate::proto;
use crate::proto::change::Change;
use crate::state::table::{Has, Index};
use crate::state::{Held, Kind, Rows, SessionByPerson, Sessions, State, Table, Touched};

/// Index `I` of `table` as a scan of every row works it out.
fn scanned<K: Kind, I: Index<K>>(table: &Table<K>) -> Vec<(I::Value, Vec<K::Key>)> {
    let mut by: BTreeMap<I::Value, Vec<K::Key>> = BTreeMap::new();
    for row in table.scan(..) {
        for value in I::values(row) {
            by.entry(value).or_default().push(K::key(row));
        }
    }
    for keys in by.values_mut() {
        keys.sort();
        keys.dedup();
    }
    by.into_iter().collect()
}

pub(super) fn agrees<K: Kind, I: Index<K>>(table: &Table<K>, what: &str)
where
    K::Indexes: Has<K, I>,
{
    assert_eq!(
        table.entries::<I>(),
        scanned::<K, I>(table),
        "{what}: index {} against a scan",
        I::NAME
    );
}

/// The rows of `K` by key: every table stands by key from the fifth
/// rules, and has no places.
fn placed<K: Held>(state: &State) -> BTreeMap<K::Key, K::Row> {
    state
        .table::<K>()
        .in_order()
        .map(|row| (K::key(row), row.clone()))
        .collect()
}

/// A copy of `before`'s rows of `K`, kept by key, with what `touched`
/// says of `K` applied to it and nothing else, is `after`'s rows.
pub(super) fn follows<K: Held>(before: &State, after: &State, touched: &Touched, what: &str) {
    assert_eq!(
        touched.kinds().any(|kind| kind == K::FIELD),
        placed::<K>(before) != placed::<K>(after),
        "{what}: {} is listed as touched exactly when its rows changed",
        K::FIELD
    );
    let mut kept = placed::<K>(before);
    match touched.of::<K>() {
        None => {}
        Some(Rows::Whole) => panic!("{what}: a change never takes {} in whole", K::FIELD),
        Some(Rows::Changed(changed)) => {
            for (key, wrote) in changed {
                match &wrote.after {
                    Some(made) => {
                        kept.insert(key.clone(), made.row.clone());
                    }
                    None => {
                        kept.remove(key);
                    }
                }
            }
        }
    }
    assert_eq!(
        kept,
        placed::<K>(after),
        "{what}: {} followed by what it touched",
        K::FIELD
    );
}

/// `change` applied to `state` as a node applies it, with what it touched,
/// and the checks every change is held to for `check`'s kinds: `check` is
/// handed the state before, after, and what the change touched.
pub(super) fn applied(
    state: &mut State,
    change: Change,
    check: impl Fn(&State, &State, &Touched),
) -> Outcome {
    let _ = state.take_touched();
    let before = state.clone();
    let kept = before.encode();
    let noted = crate::apply::apply_noting(
        state,
        proto::Change {
            change: Some(change),
        },
    );
    check(&before, state, &noted.touched);
    assert_eq!(
        before.encode(),
        kept,
        "a copy taken before is left as it was"
    );
    noted.outcome
}

fn xorshift(dice: &mut u64) -> u64 {
    *dice ^= *dice << 13;
    *dice ^= *dice >> 7;
    *dice ^= *dice << 17;
    *dice
}

fn person(id: &str) -> proto::Person {
    proto::Person {
        id: id.into(),
        email: format!("{id}@example.com"),
        name: None,
    }
}

fn start(hash: u8, who: &str, until: i64) -> Change {
    Change::StartSession(proto::StartSession {
        person: Some(person(who)),
        hash: vec![hash],
        until: Some(prost_types::Timestamp {
            seconds: until,
            nanos: 0,
        }),
    })
}

/// The newest session of `who` as control found it when the sessions were
/// a list: walked from the end, the first of theirs.
fn walked<'a>(state: &'a State, who: &str) -> Option<&'a proto::KeptSession> {
    state.table::<Sessions>().in_order().rev().find(|session| {
        session
            .person
            .as_ref()
            .is_some_and(|person| person.id == who)
    })
}

fn sessions_hold(before: &State, after: &State, touched: &Touched) {
    agrees::<Sessions, SessionByPerson>(after.table::<Sessions>(), "sessions");
    follows::<Sessions>(before, after, touched, "sessions");
    for who in ["ada", "bob", "cy"] {
        assert_eq!(
            after.table::<Sessions>().newest_of(who),
            walked(after, who),
            "the newest session of {who}"
        );
    }
}

#[test]
fn a_person_s_newest_session_is_the_last_started_whatever_its_hash() {
    let mut state = State::default();
    for (hash, who) in [(9, "ada"), (4, "bob"), (1, "ada"), (7, "bob"), (5, "ada")] {
        applied(&mut state, start(hash, who, 100), sessions_hold);
    }
    let newest = |state: &State, who: &str| {
        state
            .table::<Sessions>()
            .newest_of(who)
            .map(|session| session.hash.clone())
    };
    assert_eq!(
        newest(&state, "ada"),
        Some(vec![5]),
        "not the lowest or highest hash"
    );
    assert_eq!(newest(&state, "bob"), Some(vec![7]));
    applied(&mut state, start(9, "ada", 200), sessions_hold);
    assert_eq!(
        newest(&state, "ada"),
        Some(vec![9]),
        "a start again moves it last"
    );
    assert_eq!(
        state
            .table::<Sessions>()
            .in_order()
            .map(|session| session.hash[0])
            .collect::<Vec<_>>(),
        [4, 1, 7, 5, 9]
    );
    applied(
        &mut state,
        Change::SignOut(proto::SignOut {
            person: "ada".into(),
            hash: vec![9],
        }),
        sessions_hold,
    );
    assert_eq!(
        newest(&state, "ada"),
        Some(vec![5]),
        "signed out, the one before"
    );
    assert_eq!(newest(&state, "cy"), None);
}

#[test]
fn sessions_started_and_signed_out_keep_their_index_their_touched_and_their_copies() {
    let mut state = State::default();
    let mut dice = 11u64;
    for _ in 0..1_500 {
        let roll = xorshift(&mut dice);
        let hash = (roll % 23) as u8;
        let who = ["ada", "bob", "cy"][(roll / 23 % 3) as usize];
        let change = match roll / 69 % 3 {
            0 => Change::SignOut(proto::SignOut {
                person: who.into(),
                hash: vec![hash],
            }),
            _ => start(hash, who, (roll % 1_000) as i64),
        };
        applied(&mut state, change, sessions_hold);
    }
    assert!(!state.table::<Sessions>().is_empty());
}

fn at(seconds: i64) -> Option<prost_types::Timestamp> {
    Some(prost_types::Timestamp { seconds, nanos: 0 })
}

/// Whether a waiting row lasting `until` is still kept by a change made at
/// `made`, as the waiting changes judge it.
fn lasts(until: Option<&prost_types::Timestamp>, made: Option<&prost_types::Timestamp>) -> bool {
    let at = |time: Option<&prost_types::Timestamp>| time.map(|time| (time.seconds, time.nanos));
    match (at(until), at(made)) {
        (Some(until), Some(made)) => until > made,
        (Some(_), None) => true,
        (None, _) => false,
    }
}

#[test]
fn sign_ins_begun_taken_and_pruned_are_the_list_they_were_row_for_row() {
    let mut state = State::default();
    let mut list: Vec<proto::SignInAttempt> = Vec::new();
    let mut dice = 5u64;
    let mut clock = 1_000i64;
    for _ in 0..1_500 {
        let roll = xorshift(&mut dice);
        clock += (roll % 7) as i64;
        let id = format!("a{}", roll % 17);
        let made = at(clock);
        let change = match roll / 17 % 3 {
            0 => Change::TakeSignIn(proto::TakeSignIn {
                attempt: id.clone(),
                made,
            }),
            _ => Change::BeginSignIn(proto::BeginSignIn {
                attempt: Some(proto::SignInAttempt {
                    id: id.clone(),
                    nonce: format!("n{roll}"),
                    until: at(clock + (roll % 60) as i64),
                }),
                made,
            }),
        };
        list.retain(|attempt| lasts(attempt.until.as_ref(), made.as_ref()));
        let outcome = applied(&mut state, change.clone(), |before, after, touched| {
            agrees::<crate::state::Attempts, crate::state::AttemptByUntil>(
                after.table::<crate::state::Attempts>(),
                "attempts",
            );
            follows::<crate::state::Attempts>(before, after, touched, "attempts");
        });
        match change {
            Change::BeginSignIn(begin) => {
                let attempt = begin.attempt.expect("an attempt");
                list.retain(|known| known.id != attempt.id);
                list.push(attempt);
                assert!(matches!(outcome, Outcome::Done(_)));
            }
            Change::TakeSignIn(take) => {
                match list.iter().position(|known| known.id == take.attempt) {
                    Some(found) => {
                        let taken = list.remove(found);
                        let Outcome::Done(answer) = outcome else {
                            panic!("refused a sign-in that waits");
                        };
                        assert_eq!(answer.decode::<proto::SignInAttempt>().ok(), Some(taken));
                    }
                    None => assert!(matches!(outcome, Outcome::Refused(_))),
                }
            }
            _ => unreachable!(),
        }
        assert_eq!(
            state
                .table::<crate::state::Attempts>()
                .in_order()
                .cloned()
                .collect::<Vec<_>>(),
            list,
            "the attempts, in the list's order"
        );
    }
}

/// The refusal an outcome carries: its reason and detail, or `None` when
/// the change was done.
fn refusal(outcome: &Outcome) -> Option<(String, String, Vec<u8>)> {
    match outcome {
        Outcome::Done(_) => None,
        Outcome::Refused(refused) => Some((
            refused.reason.clone(),
            refused.detail_type.clone(),
            refused.detail.clone(),
        )),
    }
}

#[test]
fn pairings_made_approved_taken_and_pruned_are_the_list_they_were_row_for_row() {
    use crate::state::{PairingByCode, Pairings};
    let mut state = State::default();
    let mut list: Vec<proto::WaitingPairing> = Vec::new();
    let mut dice = 13u64;
    let mut clock = 1_000i64;
    let (mut refused, mut approved, mut taken) = (0, 0, 0);
    for step in 0..5_000u64 {
        let roll = xorshift(&mut dice);
        clock += (roll % 5) as i64;
        let made = at(clock);
        let id = format!("p{}", roll % 11);
        let code = format!("C{}", roll / 11 % 11);
        let change = match roll / 121 % 4 {
            0 | 1 => Change::Pair(proto::Pair {
                pairing: Some(proto::WaitingPairing {
                    id: id.clone(),
                    code: code.clone(),
                    what: Some(format!("w{step}")),
                    since: made,
                    until: at(clock + (roll % 50) as i64),
                    approved: None,
                }),
                made,
            }),
            2 => Change::ApprovePairing(proto::ApprovePairing {
                code: code.clone(),
                session: Some(proto::StartSession {
                    person: Some(person("ada")),
                    hash: vec![(roll % 200) as u8],
                    until: at(clock + 500),
                }),
                token: vec![step as u8],
                made,
            }),
            _ => Change::TakePairing(proto::TakePairing {
                pairing: id.clone(),
                made,
            }),
        };
        list.retain(|pairing| lasts(pairing.until.as_ref(), made.as_ref()));
        let outcome = applied(&mut state, change.clone(), |before, after, touched| {
            agrees::<Pairings, PairingByCode>(after.table::<Pairings>(), "pairings");
            agrees::<Pairings, crate::state::PairingByUntil>(after.table::<Pairings>(), "pairings");
            follows::<Pairings>(before, after, touched, "pairings");
            follows::<Sessions>(before, after, touched, "sessions");
        });
        match change {
            Change::Pair(pair) => {
                let pairing = pair.pairing.expect("a pairing");
                if list
                    .iter()
                    .any(|known| known.id == pairing.id || known.code == pairing.code)
                {
                    refused += 1;
                    assert_eq!(
                        refusal(&outcome),
                        refusal(&Outcome::Refused(crate::apply::malformed_for_tests(
                            "a pairing id and code that no waiting pairing has"
                        ))),
                        "the refusal, word for word"
                    );
                } else {
                    assert_eq!(refusal(&outcome), None);
                    list.push(pairing);
                }
            }
            Change::ApprovePairing(approve) => {
                match list
                    .iter()
                    .position(|known| known.code == approve.code && known.approved.is_none())
                {
                    Some(found) => {
                        approved += 1;
                        assert_eq!(refusal(&outcome), None);
                        let session = approve.session.expect("a session");
                        list[found].approved = Some(proto::ApprovedPairing {
                            person: session.person,
                            until: session.until,
                            token: approve.token,
                        });
                    }
                    None => assert!(refusal(&outcome).is_some()),
                }
            }
            Change::TakePairing(take) => match list
                .iter()
                .position(|known| known.id == take.pairing && known.approved.is_some())
            {
                Some(found) => {
                    taken += 1;
                    let gone = list.remove(found);
                    let Outcome::Done(answer) = outcome else {
                        panic!("refused a pairing that was approved");
                    };
                    assert_eq!(answer.decode::<proto::WaitingPairing>().ok(), Some(gone));
                }
                None => assert!(refusal(&outcome).is_some()),
            },
            _ => unreachable!(),
        }
        assert_eq!(
            state
                .table::<Pairings>()
                .in_order()
                .cloned()
                .collect::<Vec<_>>(),
            list,
            "the pairings, in the list's order"
        );
    }
    assert!(
        refused > 50 && approved > 50 && taken > 20,
        "every path is taken: {refused} refused, {approved} approved, {taken} taken"
    );
}

#[test]
fn a_pairing_whose_code_another_has_is_refused_whatever_its_id() {
    let mut state = State::default();
    let pair = |id: &str, code: &str| {
        Change::Pair(proto::Pair {
            pairing: Some(proto::WaitingPairing {
                id: id.into(),
                code: code.into(),
                what: None,
                since: at(1),
                until: at(100),
                approved: None,
            }),
            made: at(1),
        })
    };
    let words = refusal(&Outcome::Refused(crate::apply::malformed_for_tests(
        "a pairing id and code that no waiting pairing has",
    )));
    assert_eq!(
        refusal(&applied(&mut state, pair("p1", "AB"), |_, _, _| {})),
        None
    );
    assert_eq!(
        refusal(&applied(&mut state, pair("p2", "AB"), |_, _, _| {})),
        words
    );
    assert_eq!(
        refusal(&applied(&mut state, pair("p1", "CD"), |_, _, _| {})),
        words
    );
    assert_eq!(
        refusal(&applied(&mut state, pair("p2", "CD"), |_, _, _| {})),
        None
    );
    assert_eq!(
        state
            .table::<crate::state::Pairings>()
            .on::<crate::state::PairingByCode>(&"AB".into())
            .map(|pairing| pairing.id.clone())
            .collect::<Vec<_>>(),
        ["p1"]
    );
}

/// A state with a zone and the certificates `ids`, each for a name of its
/// own under it, proved over HTTP.
fn with_certificates(ids: &[&str]) -> State {
    let mut state = State::default();
    let create = Change::CreateZone(proto::CreateZone {
        id: "z".into(),
        domain: "example.com".into(),
        ..Default::default()
    });
    assert!(refusal(&applied(&mut state, create, |_, _, _| {})).is_none());
    for id in ids {
        let issue = Change::IssueCertificate(proto::IssueCertificate {
            id: (*id).into(),
            hostnames: vec![format!("{id}.example.com")],
            issuer: Some(proto::IssuerChosen {
                name: "le".into(),
                proof: proto::Proof::Http01 as i32,
            }),
            ..Default::default()
        });
        assert_eq!(refusal(&applied(&mut state, issue, |_, _, _| {})), None);
    }
    state
}

#[test]
fn challenges_proved_and_let_go_are_the_list_they_were_row_for_row() {
    use crate::state::{ChallengeByCertificate, Challenges};
    let certificates = ["c0", "c1", "c2", "c3"];
    let mut state = with_certificates(&certificates);
    let mut list: Vec<proto::Http01> = Vec::new();
    let mut dice = 17u64;
    let mut proved = 0;
    for step in 0..2_000u64 {
        let roll = xorshift(&mut dice);
        let certificate = certificates[(roll % 4) as usize].to_owned();
        let change = match roll / 4 % 5 {
            0 => Change::Proved(proto::Proved {
                certificate: certificate.clone(),
            }),
            _ => Change::Prove(proto::Prove {
                certificate: certificate.clone(),
                dns: Vec::new(),
                http: (0..roll / 20 % 3)
                    .map(|one| proto::Http01 {
                        token: format!("t{}", (roll / 60 + one) % 13),
                        answer: format!("a{step}"),
                        hostname: format!("{certificate}.example.com"),
                        certificate: String::new(),
                    })
                    .collect(),
            }),
        };
        let outcome = applied(&mut state, change.clone(), |before, after, touched| {
            agrees::<Challenges, ChallengeByCertificate>(after.table::<Challenges>(), "challenges");
            follows::<Challenges>(before, after, touched, "challenges");
        });
        assert_eq!(refusal(&outcome), None);
        match change {
            Change::Prove(prove) => {
                for http in prove.http {
                    list.retain(|known| known.token != http.token);
                    list.push(proto::Http01 {
                        certificate: prove.certificate.clone(),
                        ..http
                    });
                }
            }
            Change::Proved(done) => {
                proved += usize::from(
                    list.iter()
                        .any(|known| known.certificate == done.certificate),
                );
                list.retain(|known| known.certificate != done.certificate);
            }
            _ => unreachable!(),
        }
        assert_eq!(
            state
                .table::<Challenges>()
                .in_order()
                .cloned()
                .collect::<Vec<_>>(),
            list,
            "the challenges, in the list's order"
        );
    }
    assert!(proved > 50, "certificates proved with challenges: {proved}");
}

#[test]
fn a_certificate_removed_takes_its_challenges_and_no_other() {
    use crate::state::Challenges;
    let mut state = with_certificates(&["c0", "c1"]);
    for (certificate, token) in [("c0", "t1"), ("c1", "t2"), ("c0", "t3")] {
        let prove = Change::Prove(proto::Prove {
            certificate: certificate.into(),
            dns: Vec::new(),
            http: vec![proto::Http01 {
                token: token.into(),
                answer: "a".into(),
                hostname: format!("{certificate}.example.com"),
                certificate: String::new(),
            }],
        });
        assert_eq!(refusal(&applied(&mut state, prove, |_, _, _| {})), None);
    }
    let remove = Change::RemoveCertificate(proto::RemoveCertificate {
        certificate: "c0".into(),
    });
    let outcome = applied(&mut state, remove, |before, after, touched| {
        follows::<Challenges>(before, after, touched, "challenges");
    });
    assert_eq!(refusal(&outcome), None);
    assert_eq!(
        state
            .table::<Challenges>()
            .in_order()
            .map(|challenge| challenge.token.clone())
            .collect::<Vec<_>>(),
        ["t2"]
    );
}

#[test]
fn own_names_set_again_and_again_are_the_change_s_list_and_give_records_in_its_order() {
    use crate::state::OwnNames;
    let mut state = State::from(proto::State::default());
    let Ok(_) = state.put::<crate::state::Ranges>(proto::Range {
        name: "web".into(),
        r#use: proto::RangeUse::Hosts as i32,
        blocks: vec!["198.51.100.10".into()],
        held: vec![proto::range::Held {
            address: "198.51.100.10".into(),
            by: "ingress-0".into(),
        }],
        only: Vec::new(),
    });
    let create = Change::CreateZone(proto::CreateZone {
        id: "z".into(),
        domain: "example.com".into(),
        ..Default::default()
    });
    assert_eq!(refusal(&applied(&mut state, create, |_, _, _| {})), None);
    let mut dice = 19u64;
    let mut done = 0;
    for _ in 0..400 {
        let roll = xorshift(&mut dice);
        let count = roll % 4;
        let names: Vec<proto::set_own_names::Named> = (0..count)
            .map(|one| {
                let host = format!("n{}.example.com", (roll / 4 + one * 3) % 6);
                let mut name = proto::OwnName {
                    program: 0,
                    hostname: host.clone(),
                    certificate: format!("c-{host}"),
                    from: Vec::new(),
                };
                name.set_program(if one % 2 == 0 {
                    proto::own_name::Program::Api
                } else {
                    proto::own_name::Program::Console
                });
                proto::set_own_names::Named {
                    name: Some(name),
                    issuer: Some(proto::IssuerChosen {
                        name: "le".into(),
                        proof: proto::Proof::Http01 as i32,
                    }),
                }
            })
            .collect();
        let mut wanted: Vec<proto::OwnName> = names
            .iter()
            .filter_map(|named| named.name.clone())
            .collect();
        wanted.sort_by(|one, other| one.hostname.cmp(&other.hostname));
        let was: Vec<proto::OwnName> = state.table::<OwnNames>().in_order().cloned().collect();
        let outcome = applied(
            &mut state,
            Change::SetOwnNames(proto::SetOwnNames { names, made: None }),
            |before, after, touched| {
                agrees::<OwnNames, crate::state::OwnNameByCertificate>(
                    after.table::<OwnNames>(),
                    "own names",
                );
                follows::<OwnNames>(before, after, touched, "own names");
            },
        );
        let now: Vec<proto::OwnName> = state.table::<OwnNames>().in_order().cloned().collect();
        match refusal(&outcome) {
            None => {
                done += 1;
                assert_eq!(now, wanted, "the change's names, by key");
                let recorded: Vec<String> = state
                    .table::<crate::state::Zones>()
                    .in_order()
                    .next()
                    .expect("a zone")
                    .records
                    .iter()
                    .filter(|record| record.kind() == proto::RecordKind::A)
                    .map(|record| record.name.clone())
                    .collect();
                let named: Vec<String> = wanted.iter().map(|own| own.hostname.clone()).collect();
                assert_eq!(recorded, named, "their records, by key");
            }
            Some(_) => assert_eq!(now, was, "a refused change leaves the names"),
        }
    }
    assert!(done > 100, "changes done: {done}");
}

#[test]
fn a_state_read_whole_or_given_without_its_tables_touches_every_kind_whole() {
    use crate::state::{Attempts, Challenges, OwnNames, Pairings};
    fn whole<K: Held>(touched: &Touched) {
        assert!(
            matches!(touched.of::<K>(), Some(Rows::Whole)),
            "{} is taken in whole",
            K::FIELD
        );
        assert!(
            touched.kinds().any(|kind| kind == K::FIELD),
            "{} is listed",
            K::FIELD
        );
    }
    let mut read = State::decode(&State::default().encode()).expect("read");
    let mut given = State::from(proto::State::default());
    for touched in [read.take_touched(), given.take_touched()] {
        whole::<Sessions>(&touched);
        whole::<Attempts>(&touched);
        whole::<Pairings>(&touched);
        whole::<Challenges>(&touched);
        whole::<OwnNames>(&touched);
    }
}

/// A state with `waiting` sign-ins and as many pairings, none of whose time
/// is up before `1_000_000`, and as many sessions.
fn waiting(waiting: u32) -> State {
    let mut state = State::default();
    for n in 0..waiting {
        let Ok(_) = state.put::<crate::state::Attempts>(proto::SignInAttempt {
            id: format!("a{n}"),
            nonce: format!("n{n}"),
            until: at(1_000_000),
        });
        state
            .put::<crate::state::Pairings>(proto::WaitingPairing {
                id: format!("p{n}"),
                code: format!("C{n}"),
                until: at(1_000_000),
                ..Default::default()
            })
            .expect("a code of its own");
        let Ok(_) = state.put::<Sessions>(proto::KeptSession {
            person: Some(person("ada")),
            hash: n.to_be_bytes().to_vec(),
            until: None,
        });
    }
    let _ = state.take_touched();
    state
}

fn begin(id: &str) -> proto::Change {
    proto::Change {
        change: Some(Change::BeginSignIn(proto::BeginSignIn {
            attempt: Some(proto::SignInAttempt {
                id: id.into(),
                nonce: "n".into(),
                until: at(2_000_000),
            }),
            made: at(10),
        })),
    }
}

/// `ended` sign-ins and as many pairings put in `state`, each of whose time
/// is up at `5`.
fn ended(mut state: State, ended: u32) -> State {
    for n in 0..ended {
        let Ok(_) = state.put::<crate::state::Attempts>(proto::SignInAttempt {
            id: format!("e{n}"),
            nonce: format!("n{n}"),
            until: at(5),
        });
        state
            .put::<crate::state::Pairings>(proto::WaitingPairing {
                id: format!("q{n}"),
                code: format!("E{n}"),
                until: at(5),
                ..Default::default()
            })
            .expect("a code of its own");
    }
    let _ = state.take_touched();
    state
}

fn begun(mut state: State) -> crate::state::Cost {
    crate::state::cost_of(|| {
        let _ = crate::apply::apply_to(&mut state, begin("new"));
    })
}

#[test]
fn a_waiting_change_reads_the_sign_ins_and_the_pairings_whose_time_is_up_and_no_other() {
    let baseline = begun(waiting(0));
    for (waits, gone) in [(40, 0), (4_000, 0), (0, 1), (40, 40), (4_000, 40)] {
        let cost = begun(ended(waiting(waits), gone));
        let both = 2 * u64::from(gone);
        assert_eq!(
            (cost.read, cost.written, cost.walks),
            (
                baseline.read + both,
                baseline.written + both,
                baseline.walks
            ),
            "{waits} waiting and {gone} ended: a read and a delete for each sign-in and pairing whose time is up, \
             against the baseline, what every change costs for other kinds: {baseline:?}"
        );
    }
}

#[test]
fn a_waiting_row_is_forgotten_as_the_walk_of_every_row_forgot_it() {
    use crate::state::{Attempts, Pairings};
    let time = |seconds: i64, nanos: i32| Some(prost_types::Timestamp { seconds, nanos });
    let untils = [
        None,
        time(-1, 0),
        time(99, 999_999_999),
        time(100, 0),
        time(100, 1),
        time(101, 0),
        time(i64::MAX, i32::MAX),
    ];
    for made in [None, time(100, 0), time(i64::MIN, i32::MIN)] {
        let mut state = State::default();
        for (n, until) in untils.iter().enumerate() {
            let Ok(_) = state.put::<Attempts>(proto::SignInAttempt {
                id: format!("a{n}"),
                nonce: "n".into(),
                until: *until,
            });
            state
                .put::<Pairings>(proto::WaitingPairing {
                    id: format!("p{n}"),
                    code: format!("C{n}"),
                    until: *until,
                    ..Default::default()
                })
                .expect("a code of its own");
        }
        let kept: Vec<_> = untils
            .iter()
            .filter(|until| lasts(until.as_ref(), made.as_ref()))
            .copied()
            .collect();
        let _ = crate::apply::apply_to(
            &mut state,
            proto::Change {
                change: Some(Change::TakeSignIn(proto::TakeSignIn {
                    attempt: "nobody".into(),
                    made,
                })),
            },
        );
        assert_eq!(
            state
                .table::<Attempts>()
                .in_order()
                .map(|attempt| attempt.until)
                .collect::<Vec<_>>(),
            kept,
            "the sign-ins kept by a change made at {made:?}"
        );
        assert_eq!(
            state
                .table::<Pairings>()
                .in_order()
                .map(|pairing| pairing.until)
                .collect::<Vec<_>>(),
            kept,
            "the pairings kept by a change made at {made:?}"
        );
    }
}

#[test]
#[ignore = "a measurement, run in release"]
fn what_a_waiting_change_costs_by_how_many_wait() {
    for count in [0, 1_000, 10_000] {
        let mut state = waiting(count);
        let started = std::time::Instant::now();
        for n in 0..100 {
            let _ = crate::apply::apply_to(&mut state, begin(&format!("b{}", n % 10)));
        }
        println!(
            "{count} sign-ins and {count} pairings waiting: a sign-in begun takes {:?}",
            started.elapsed() / 100
        );
    }
}

#[test]
fn the_prune_by_time_leaves_the_bytes_and_touched_a_prune_in_blob_order_leaves() {
    use crate::state::{Attempts, Pairings};
    let mut state = State::default();
    for (n, id) in ["z9", "a1", "m5", "b2", "y8", "c3", "x7", "d4"]
        .into_iter()
        .enumerate()
    {
        let ends = 50 - n as i64;
        let until = at(if n % 3 == 0 { ends } else { 500 });
        let Ok(_) = state.put::<Attempts>(proto::SignInAttempt {
            id: id.into(),
            nonce: "n".into(),
            until,
        });
        state
            .put::<Pairings>(proto::WaitingPairing {
                id: format!("p{id}"),
                code: format!("C{}", 7 - n),
                until: at(if n % 2 == 0 { ends } else { 500 }),
                ..Default::default()
            })
            .expect("a code of its own");
    }
    let _ = state.take_touched();
    let mut by_order = state.clone();
    let made = at(100);
    for gone in by_order
        .table::<Attempts>()
        .in_order()
        .filter(|attempt| !lasts(attempt.until.as_ref(), made.as_ref()))
        .map(|attempt| attempt.id.clone())
        .collect::<Vec<_>>()
    {
        by_order.delete::<Attempts>(&gone);
    }
    for gone in by_order
        .table::<Pairings>()
        .in_order()
        .filter(|pairing| !lasts(pairing.until.as_ref(), made.as_ref()))
        .map(|pairing| pairing.id.clone())
        .collect::<Vec<_>>()
    {
        by_order.delete::<Pairings>(&gone);
    }
    let in_order = by_order.take_touched();
    let noted = crate::apply::apply_noting(
        &mut state,
        proto::Change {
            change: Some(Change::TakeSignIn(proto::TakeSignIn {
                attempt: "nobody".into(),
                made,
            })),
        },
    );
    assert!(matches!(noted.outcome, Outcome::Refused(_)), "nobody waits");
    assert_eq!(state.table::<Attempts>().len(), 5, "three sign-ins went");
    assert_eq!(state.table::<Pairings>().len(), 4, "four pairings went");
    assert_eq!(state.encode(), by_order.encode(), "the same bytes");
    assert_eq!(noted.touched.of::<Attempts>(), in_order.of::<Attempts>());
    assert_eq!(noted.touched.of::<Pairings>(), in_order.of::<Pairings>());
    assert_eq!(
        noted.touched.kinds().collect::<Vec<_>>(),
        in_order.kinds().collect::<Vec<_>>()
    );
}

#[test]
fn a_pairing_refused_for_its_code_leaves_the_pairings_the_sessions_and_touched_as_they_were() {
    use crate::state::{PairingByCode, Pairings};
    let mut state = State::default();
    let pair = |id: &str, code: &str| {
        Change::Pair(proto::Pair {
            pairing: Some(proto::WaitingPairing {
                id: id.into(),
                code: code.into(),
                what: None,
                since: at(1),
                until: at(100),
                approved: None,
            }),
            made: at(1),
        })
    };
    for (hash, who) in [(1, "ada"), (2, "bob")] {
        applied(&mut state, start(hash, who, 100), |_, _, _| {});
    }
    for (id, code) in [("p1", "AB"), ("p2", "CD")] {
        assert_eq!(
            refusal(&applied(&mut state, pair(id, code), |_, _, _| {})),
            None
        );
    }
    let _ = state.take_touched();
    let before = state.clone();
    let noted = crate::apply::apply_noting(
        &mut state,
        proto::Change {
            change: Some(pair("p3", "CD")),
        },
    );
    assert_eq!(
        refusal(&noted.outcome),
        refusal(&Outcome::Refused(crate::apply::malformed_for_tests(
            "a pairing id and code that no waiting pairing has"
        ))),
        "the refusal, word for word"
    );
    assert!(
        noted.touched.is_empty(),
        "nothing touched: {:?}",
        noted.touched
    );
    assert_eq!(state.table::<Pairings>(), before.table::<Pairings>());
    assert_eq!(state.table::<Sessions>(), before.table::<Sessions>());
    agrees::<Pairings, PairingByCode>(state.table::<Pairings>(), "pairings");
    assert_eq!(
        state
            .table::<Pairings>()
            .on::<PairingByCode>(&"CD".into())
            .map(|pairing| pairing.id.clone())
            .collect::<Vec<_>>(),
        ["p2"],
        "the code is still the first pairing's"
    );
    assert_eq!(state.encode(), before.encode(), "the same bytes");
}

#[test]
fn a_second_pairing_of_a_code_another_holds_is_refused_by_the_table_itself() {
    use crate::state::{PairingByCode, Pairings};
    let pairing = |id: &str, code: &str| proto::WaitingPairing {
        id: id.into(),
        code: code.into(),
        until: at(100),
        ..Default::default()
    };
    let mut state = State::default();
    state
        .put::<Pairings>(pairing("p1", "AB"))
        .expect("a code of its own");
    state
        .put::<Pairings>(pairing("p2", "CD"))
        .expect("a code of its own");
    let _ = state.take_touched();
    let before = state.clone();
    let refused = state.put::<Pairings>(pairing("p3", "AB"));
    assert!(refused.is_err(), "the table refuses the put");
    assert_eq!(
        state
            .table::<Pairings>()
            .clashes::<PairingByCode>(&"p3".into(), &pairing("p3", "AB"))
            .map(|holder| holder.id.clone()),
        Some(String::from("p1")),
        "for the code the first pairing holds"
    );
    let touched = state.take_touched();
    assert!(touched.is_empty(), "nothing touched: {touched:?}");
    assert_eq!(state.table::<Pairings>(), before.table::<Pairings>());
    agrees::<Pairings, PairingByCode>(state.table::<Pairings>(), "pairings");
    assert_eq!(state.encode(), before.encode(), "the same bytes");
    let moved = state.update::<Pairings, _>(&"p2".into(), |row| row.code = "AB".into());
    assert!(
        matches!(moved, Some(Err(_))),
        "nor can a row change to a code another holds"
    );
    assert_eq!(state.encode(), before.encode(), "the same bytes still");
}

#[test]
fn a_state_whose_bytes_hold_two_pairings_of_one_code_is_refused_at_load_in_words() {
    use crate::state::{Pairings, Unreadable, Untaken};
    let mut state = State::default();
    state
        .put::<Pairings>(proto::WaitingPairing {
            id: "p1".into(),
            code: "AB".into(),
            ..Default::default()
        })
        .expect("a code of its own");
    let mut whole = state.encode();
    prost::encoding::message::encode(
        27,
        &proto::WaitingPairing {
            id: "p2".into(),
            code: "AB".into(),
            ..Default::default()
        },
        &mut whole,
    );
    let refused = State::decode(&whole).expect_err("two pairings of one code");
    assert!(matches!(
        &refused,
        Unreadable::Rows(Untaken::Clash {
            field: "pairings",
            index: "PairingByCode",
            ..
        })
    ));
    assert_eq!(
        refused.to_string(),
        "the state lists rows no table holds: pairings: the row of key \"p2\" holds a value of the unique index PairingByCode that the row of key \"p1\" holds"
    );
}

use super::{Answer, Applied, given, malformed, proto, start_session};

fn later(until: Option<&prost_types::Timestamp>, made: Option<&prost_types::Timestamp>) -> bool {
    let at = |time: Option<&prost_types::Timestamp>| time.map(|time| (time.seconds, time.nanos));
    match (at(until), at(made)) {
        (Some(until), Some(made)) => until > made,
        (Some(_), None) => true,
        (None, _) => false,
    }
}

fn prune(state: &mut proto::State, made: Option<&prost_types::Timestamp>) {
    state
        .attempts
        .retain(|attempt| later(attempt.until.as_ref(), made));
    state
        .pairings
        .retain(|pairing| later(pairing.until.as_ref(), made));
}

fn not_waiting() -> Applied {
    Err(proto::NotWaiting {}.into())
}

pub fn begin_sign_in(state: &mut proto::State, change: proto::BeginSignIn) -> Applied {
    prune(state, change.made.as_ref());
    let attempt = change
        .attempt
        .ok_or_else(|| malformed("the sign-in that begins"))?;
    given(&attempt.id, "the sign-in's id")?;
    given(&attempt.nonce, "the sign-in's nonce")?;
    if attempt.until.is_none() {
        return Err(malformed("when the sign-in is forgotten"));
    }
    state.attempts.retain(|known| known.id != attempt.id);
    state.attempts.push(attempt.clone());
    Ok(Answer::of(&attempt))
}

pub fn take_sign_in(state: &mut proto::State, change: proto::TakeSignIn) -> Applied {
    prune(state, change.made.as_ref());
    let Some(at) = state
        .attempts
        .iter()
        .position(|attempt| attempt.id == change.attempt)
    else {
        return not_waiting();
    };
    let attempt = state.attempts.remove(at);
    Ok(Answer::of(&attempt))
}

pub fn pair(state: &mut proto::State, change: proto::Pair) -> Applied {
    prune(state, change.made.as_ref());
    let pairing = change.pairing.ok_or_else(|| malformed("the pairing"))?;
    given(&pairing.id, "the pairing's id")?;
    given(&pairing.code, "the pairing's code")?;
    if pairing.until.is_none() || pairing.approved.is_some() {
        return Err(malformed("a pairing that waits, and when it is forgotten"));
    }
    if state
        .pairings
        .iter()
        .any(|known| known.id == pairing.id || known.code == pairing.code)
    {
        return Err(malformed(
            "a pairing id and code that no waiting pairing has",
        ));
    }
    state.pairings.push(pairing.clone());
    Ok(Answer::of(&pairing))
}

pub fn approve_pairing(state: &mut proto::State, change: proto::ApprovePairing) -> Applied {
    prune(state, change.made.as_ref());
    let Some(at) = state
        .pairings
        .iter()
        .position(|pairing| pairing.code == change.code && pairing.approved.is_none())
    else {
        return not_waiting();
    };
    if change.token.is_empty() {
        return Err(malformed("the session's sealed token"));
    }
    let session = change
        .session
        .ok_or_else(|| malformed("the session the program gets"))?;
    let (person, until) = (session.person.clone(), session.until);
    let answer = start_session(state, session)?;
    state.pairings[at].approved = Some(proto::ApprovedPairing {
        person,
        until,
        token: change.token,
    });
    Ok(answer)
}

pub fn take_pairing(state: &mut proto::State, change: proto::TakePairing) -> Applied {
    prune(state, change.made.as_ref());
    let Some(at) = state
        .pairings
        .iter()
        .position(|pairing| pairing.id == change.pairing && pairing.approved.is_some())
    else {
        return not_waiting();
    };
    let pairing = state.pairings.remove(at);
    Ok(Answer::of(&pairing))
}

#[cfg(test)]
mod tests {
    use super::super::{Outcome, apply_to};
    use super::*;
    use crate::state::State;
    use proto::change::Change;

    fn apply(state: &mut State, change: proto::Change) -> Outcome {
        apply_to(state, change)
    }

    fn at(seconds: i64) -> Option<prost_types::Timestamp> {
        Some(prost_types::Timestamp { seconds, nanos: 0 })
    }

    fn run(state: &mut State, change: Change) -> Outcome {
        apply(
            state,
            proto::Change {
                change: Some(change),
            },
        )
    }

    fn refused_with(outcome: Outcome) -> String {
        match outcome {
            Outcome::Refused(refusal) => refusal.detail_type,
            Outcome::Done(answer) => panic!("done: {answer:?}"),
        }
    }

    fn done<M: prost::Message + Default>(outcome: Outcome) -> M {
        match outcome {
            Outcome::Done(answer) => answer.decode().unwrap(),
            Outcome::Refused(refusal) => panic!("refused: {refusal:?}"),
        }
    }

    #[test]
    fn a_sign_in_is_taken_once_and_forgotten_when_its_time_is_up() {
        let mut state = State::default();
        let begin = |id: &str, until| {
            Change::BeginSignIn(proto::BeginSignIn {
                attempt: Some(proto::SignInAttempt {
                    id: String::from(id),
                    nonce: String::from("n"),
                    until,
                }),
                made: at(100),
            })
        };
        done::<proto::SignInAttempt>(run(&mut state, begin("a-1", at(700))));
        done::<proto::SignInAttempt>(run(&mut state, begin("a-2", at(700))));
        let take = |id: &str, made| {
            Change::TakeSignIn(proto::TakeSignIn {
                attempt: String::from(id),
                made,
            })
        };
        let taken: proto::SignInAttempt = done(run(&mut state, take("a-1", at(200))));
        assert_eq!(taken.nonce, "n");
        assert_eq!(
            refused_with(run(&mut state, take("a-1", at(200)))),
            "virtax.cluster.NotWaiting"
        );
        assert_eq!(
            refused_with(run(&mut state, take("a-2", at(700)))),
            "virtax.cluster.NotWaiting"
        );
        assert!(state.attempts.is_empty());
    }

    #[test]
    fn a_pairing_is_approved_with_a_session_and_taken_once() {
        let mut state = State::default();
        done::<proto::WaitingPairing>(run(
            &mut state,
            Change::Pair(proto::Pair {
                pairing: Some(proto::WaitingPairing {
                    id: String::from("p-1"),
                    code: String::from("AB12CD34"),
                    what: Some(String::from("vx on build-7")),
                    since: at(100),
                    until: at(700),
                    approved: None,
                }),
                made: at(100),
            }),
        ));
        let take = Change::TakePairing(proto::TakePairing {
            pairing: String::from("p-1"),
            made: at(150),
        });
        assert_eq!(
            refused_with(run(&mut state, take.clone())),
            "virtax.cluster.NotWaiting"
        );
        let approve = |code: &str| {
            Change::ApprovePairing(proto::ApprovePairing {
                code: String::from(code),
                session: Some(proto::StartSession {
                    person: Some(proto::Person {
                        id: String::from("ada"),
                        ..Default::default()
                    }),
                    hash: vec![1, 2, 3],
                    until: at(9_000),
                }),
                token: vec![9, 9],
                made: at(200),
            })
        };
        assert_eq!(
            refused_with(run(&mut state, approve("ZZZZ"))),
            "virtax.cluster.NotWaiting"
        );
        let started: proto::Started = done(run(&mut state, approve("AB12CD34")));
        assert_eq!(started.person.unwrap().id, "ada");
        assert_eq!(state.sessions.len(), 1);
        assert_eq!(
            refused_with(run(&mut state, approve("AB12CD34"))),
            "virtax.cluster.NotWaiting"
        );
        let taken: proto::WaitingPairing = done(run(&mut state, take.clone()));
        assert_eq!(taken.approved.unwrap().token, [9, 9]);
        assert_eq!(
            refused_with(run(&mut state, take)),
            "virtax.cluster.NotWaiting"
        );
        assert!(state.pairings.is_empty());
    }
}

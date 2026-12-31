use super::*;

fn either() -> proto::IssuerChosen {
    proto::IssuerChosen {
        name: String::from("letsencrypt"),
        proof: proto::Proof::Either as i32,
    }
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| String::from(*name)).collect()
}

fn refused_for(state: &State, asked: &[&str]) -> Option<String> {
    provable(state, &names(asked), &either())
        .err()
        .map(|refusal| refusal.decode::<proto::OutsideZones>().unwrap().hostname)
}

#[test]
fn an_issuer_that_proves_both_ways_refuses_only_what_neither_way_can_prove() {
    let mut state = State::default();
    let Ok(_) = state.put::<crate::state::Zones>(proto::Zone {
        id: String::from("z-1"),
        domain: String::from("cluster.example.com"),
        ..Default::default()
    });
    assert_eq!(refused_for(&state, &["api.cluster.example.com"]), None);
    assert_eq!(
        refused_for(&state, &["demo3.virtax.dev"]),
        None,
        "over HTTP"
    );
    assert_eq!(
        refused_for(&state, &["api.cluster.example.com", "demo3.virtax.dev"]),
        None,
        "over HTTP for all"
    );
    assert_eq!(refused_for(&state, &["*.cluster.example.com"]), None);
    assert_eq!(
        refused_for(&state, &["*.virtax.dev"]).as_deref(),
        Some("*.virtax.dev"),
        "a wildcard needs DNS and lies in no zone"
    );
    assert_eq!(
        refused_for(&state, &["*.cluster.example.com", "demo3.virtax.dev"]).as_deref(),
        Some("demo3.virtax.dev"),
        "a wildcard needs DNS for the whole certificate"
    );
}

use super::*;
use virtax_cluster::proto::{Dns, Ingress, Learner, Listener, Member, Range, Zone, range::Held};
use virtax_cluster::state::{Listeners, Ranges};

/// `state` with the one listener of [`listener`].
fn listening(mut state: State) -> State {
    let Ok(_) = state.put::<Listeners>(listener());
    state
}

/// `whole` with `members`, `zones` and `hosts` put in their order.
fn whole(
    mut whole: State,
    members: Vec<Member>,
    zones: Vec<Zone>,
    hosts: Vec<virtax_cluster::proto::Host>,
) -> State {
    for member in members {
        let Ok(_) = whole.put::<virtax_cluster::state::Members>(member);
    }
    for zone in zones {
        let Ok(_) = whole.put::<Zones>(zone);
    }
    for host in hosts {
        whole.put::<Hosts>(host).expect("hostnames differ");
    }
    whole
}

fn rewrite_all<K: virtax_cluster::state::Held>(state: &mut State, change: impl Fn(&mut K::Row)) {
    let rows: Vec<K::Row> = state.table::<K>().in_order().cloned().collect();
    for mut row in rows {
        change(&mut row);
        assert!(state.put::<K>(row).is_ok(), "the row is written again");
    }
}

fn names() -> Vec<String> {
    vec![
        String::from("api.cluster.example.com"),
        String::from("app.cluster.example.com"),
    ]
}

fn ingress(health: Health) -> Member {
    let mut member = Member {
        node: Some(Learner {
            kind: Some(learner::Kind::Ingress(Ingress {
                name: String::from("ingress-0"),
                ..Default::default()
            })),
        }),
        ..Default::default()
    };
    member.set_health(health);
    member
}

fn zone() -> Zone {
    Zone {
        domain: String::from("cluster.example.com"),
        ..Default::default()
    }
}

fn listener() -> Listener {
    Listener {
        node: String::from("ingress-0"),
        dns: Some(Dns::default()),
    }
}

const DNS: configuration::Challenge = configuration::Challenge::Dns01;

#[test]
fn a_name_in_no_zone_is_not_ordered() {
    let state = listening(whole(
        State::from(virtax_cluster::proto::State {
            ..Default::default()
        }),
        vec![ingress(Health::Alive)],
        Vec::new(),
        Vec::new(),
    ));
    assert!(!provable(&state, &names(), DNS));
}

#[test]
fn a_zone_with_no_live_dns_listener_is_not_ordered() {
    let mut state = whole(
        State::from(virtax_cluster::proto::State {
            ..Default::default()
        }),
        vec![ingress(Health::Alive)],
        vec![zone()],
        Vec::new(),
    );
    assert!(!provable(&state, &names(), DNS));
    let Ok(_) = state.put::<Listeners>(listener());
    let Ok(_) = state.put::<virtax_cluster::state::Members>(ingress(Health::Dead));
    assert!(!provable(&state, &names(), DNS));
}

#[test]
fn a_zone_and_a_live_dns_listener_are_ordered_once() {
    let state = listening(whole(
        State::from(virtax_cluster::proto::State {
            ..Default::default()
        }),
        vec![ingress(Health::Alive)],
        vec![zone()],
        Vec::new(),
    ));
    assert!(provable(&state, &names(), DNS));
    assert!(due(true, false, None, false));
    assert!(due(true, false, Some(Duration::from_secs(1)), false));
}

#[test]
fn http_is_proven_only_with_a_live_ingress_node_that_holds_a_hosts_address() {
    let mut range = Range {
        held: vec![Held {
            address: String::from("10.0.63.101"),
            by: String::from("ingress-0"),
        }],
        ..Default::default()
    };
    let http = configuration::Challenge::Http01;
    let mut state = whole(
        State::from(virtax_cluster::proto::State {
            ..Default::default()
        }),
        vec![ingress(Health::Alive)],
        Vec::new(),
        Vec::new(),
    );
    let Ok(_) = state.put::<Ranges>(range.clone());
    assert!(
        !provable(&state, &names(), http),
        "a ports range proves nothing"
    );
    range.set_use(RangeUse::Hosts);
    let Ok(_) = state.put::<Ranges>(range);
    for hostname in names() {
        state
            .put::<Hosts>(virtax_cluster::proto::Host {
                id: hostname.clone(),
                hostname,
                ..Default::default()
            })
            .expect("hostnames differ");
    }
    assert!(
        !provable(&state, &names(), http),
        "a name that does not resolve to the cluster yet is not ordered"
    );
    rewrite_all::<Hosts>(&mut state, |host| host.resolves = true);
    assert!(provable(&state, &names(), http));
    let Ok(_) = state.put::<virtax_cluster::state::Members>(ingress(Health::Dead));
    assert!(!provable(&state, &names(), http));
}

#[test]
fn a_failed_order_is_tried_again_after_the_hour_and_not_before() {
    assert!(!due(false, true, Some(Duration::from_secs(60)), false));
    assert!(!due(
        false,
        true,
        Some(AGAIN - Duration::from_secs(1)),
        false
    ));
    assert!(due(false, true, Some(AGAIN), false));
    assert!(!due(false, false, Some(AGAIN), false));
}

#[test]
fn a_failed_order_is_tried_again_at_once_when_what_it_failed_for_changed() {
    assert!(due(false, true, Some(Duration::from_secs(60)), true));
    let http = configuration::Challenge::Http01;
    let mut state = whole(
        State::from(virtax_cluster::proto::State {
            ..Default::default()
        }),
        vec![ingress(Health::Alive)],
        Vec::new(),
        vec![virtax_cluster::proto::Host {
            hostname: String::from("demo3.example.com"),
            ..Default::default()
        }],
    );
    let demo = vec![String::from("demo3.example.com")];
    let failed_with = grounds(&state, &demo, http);
    rewrite_all::<Hosts>(&mut state, |host| host.resolves = true);
    assert_ne!(
        grounds(&state, &demo, http),
        failed_with,
        "the name resolves now"
    );
    let dns = configuration::Challenge::Dns01;
    let mut state = listening(whole(
        State::from(virtax_cluster::proto::State {
            ..Default::default()
        }),
        vec![ingress(Health::Alive)],
        vec![zone()],
        Vec::new(),
    ));
    let failed_with = grounds(&state, &names(), dns);
    assert_eq!(
        grounds(&state, &names(), dns),
        failed_with,
        "nothing changed"
    );
    rewrite_all::<Zones>(&mut state, |zone| zone.delegated = true);
    assert_ne!(
        grounds(&state, &names(), dns),
        failed_with,
        "the zone is handed over now"
    );
}

fn both() -> configuration::Acme {
    toml::from_str(
        "name = \"letsencrypt\"\ndirectory = \"https://acme\"\nchallenges = [\"dns-01\", \"http-01\"]\n",
    )
    .unwrap()
}

#[test]
fn an_issuer_that_proves_both_ways_uses_dns_in_a_handed_over_zone_and_http_elsewhere() {
    let mut state = whole(
        State::from(virtax_cluster::proto::State::default()),
        Vec::new(),
        vec![zone()],
        Vec::new(),
    );
    let inside = vec![String::from("api.cluster.example.com")];
    let outside = vec![String::from("demo3.virtax.dev")];
    let mixed = vec![
        String::from("api.cluster.example.com"),
        String::from("demo3.virtax.dev"),
    ];
    let wildcard = vec![String::from("*.cluster.example.com")];
    assert_eq!(
        way(&state, &inside, &both()),
        configuration::Challenge::Http01,
        "the zone is not handed over yet"
    );
    rewrite_all::<Zones>(&mut state, |zone| zone.delegated = true);
    assert_eq!(
        way(&state, &inside, &both()),
        configuration::Challenge::Dns01
    );
    assert_eq!(
        way(&state, &outside, &both()),
        configuration::Challenge::Http01
    );
    assert_eq!(
        way(&state, &mixed, &both()),
        configuration::Challenge::Http01,
        "not every name is in a handed-over zone"
    );
    assert_eq!(
        way(&state, &wildcard, &both()),
        configuration::Challenge::Dns01
    );
}

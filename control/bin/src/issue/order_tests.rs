use super::*;
use virtax_cluster::proto::{Dns, Ingress, Learner, Listener, Member, Range, Zone, range::Held};

/// A state of `rest` with `members` put in their order.
fn with_members(
    mut state: virtax_cluster::state::State,
    members: impl IntoIterator<Item = virtax_cluster::proto::Member>,
) -> virtax_cluster::state::State {
    for member in members {
        let Ok(_) = state.put::<virtax_cluster::state::Members>(member);
    }
    state
}

fn names() -> Vec<String> {
    vec![
        String::from("api.staging.virtax.dev"),
        String::from("app.staging.virtax.dev"),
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
        domain: String::from("staging.virtax.dev"),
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
    let state = with_members(
        virtax_cluster::state::State::from(virtax_cluster::proto::State {
            listeners: vec![listener()],
            ..Default::default()
        }),
        vec![ingress(Health::Alive)],
    );
    assert!(!provable(&state, &names(), DNS));
}

#[test]
fn a_zone_with_no_live_dns_listener_is_not_ordered() {
    let mut state = with_members(
        virtax_cluster::state::State::from(virtax_cluster::proto::State {
            zones: vec![zone()],
            ..Default::default()
        }),
        vec![ingress(Health::Alive)],
    );
    assert!(!provable(&state, &names(), DNS));
    state.listeners.push(listener());
    let Ok(_) = state.put::<virtax_cluster::state::Members>(ingress(Health::Dead));
    assert!(!provable(&state, &names(), DNS));
}

#[test]
fn a_zone_and_a_live_dns_listener_are_ordered_once() {
    let state = with_members(
        virtax_cluster::state::State::from(virtax_cluster::proto::State {
            zones: vec![zone()],
            listeners: vec![listener()],
            ..Default::default()
        }),
        vec![ingress(Health::Alive)],
    );
    assert!(provable(&state, &names(), DNS));
    assert!(due(true, false, None, false));
    assert!(due(true, false, Some(Duration::from_secs(1)), false));
}

#[test]
fn http_is_proven_only_with_a_live_ingress_node_that_holds_a_hosts_address() {
    let mut range = Range {
        held: vec![Held {
            address: String::from("10.20.63.101"),
            by: String::from("ingress-0"),
        }],
        ..Default::default()
    };
    let http = configuration::Challenge::Http01;
    let mut state = with_members(
        virtax_cluster::state::State::from(virtax_cluster::proto::State {
            ranges: vec![range.clone()],
            ..Default::default()
        }),
        vec![ingress(Health::Alive)],
    );
    assert!(
        !provable(&state, &names(), http),
        "a ports range proves nothing"
    );
    range.set_use(RangeUse::Hosts);
    state.ranges = vec![range];
    state.hosts = names()
        .into_iter()
        .map(|hostname| virtax_cluster::proto::Host {
            hostname,
            ..Default::default()
        })
        .collect();
    assert!(
        !provable(&state, &names(), http),
        "a name that does not resolve to the cluster yet is not ordered"
    );
    for host in &mut state.hosts {
        host.resolves = true;
    }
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
    let mut state = with_members(
        virtax_cluster::state::State::from(virtax_cluster::proto::State {
            hosts: vec![virtax_cluster::proto::Host {
                hostname: String::from("demo3.example.com"),
                ..Default::default()
            }],
            ..Default::default()
        }),
        vec![ingress(Health::Alive)],
    );
    let demo = vec![String::from("demo3.example.com")];
    let failed_with = grounds(&state, &demo, http);
    state.hosts[0].resolves = true;
    assert_ne!(
        grounds(&state, &demo, http),
        failed_with,
        "the name resolves now"
    );
    let dns = configuration::Challenge::Dns01;
    let mut state = with_members(
        virtax_cluster::state::State::from(virtax_cluster::proto::State {
            zones: vec![zone()],
            listeners: vec![listener()],
            ..Default::default()
        }),
        vec![ingress(Health::Alive)],
    );
    let failed_with = grounds(&state, &names(), dns);
    assert_eq!(
        grounds(&state, &names(), dns),
        failed_with,
        "nothing changed"
    );
    state.zones[0].delegated = true;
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
    let mut state = virtax_cluster::state::State::from(virtax_cluster::proto::State {
        zones: vec![zone()],
        ..Default::default()
    });
    let inside = vec![String::from("api.staging.virtax.dev")];
    let outside = vec![String::from("demo3.virtax.dev")];
    let mixed = vec![
        String::from("api.staging.virtax.dev"),
        String::from("demo3.virtax.dev"),
    ];
    let wildcard = vec![String::from("*.staging.virtax.dev")];
    assert_eq!(
        way(&state, &inside, &both()),
        configuration::Challenge::Http01,
        "the zone is not handed over yet"
    );
    state.zones[0].delegated = true;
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

use super::*;
use virtax_cluster::state::{Networks, State};

#[test]
fn networks_are_listed_in_the_order_they_were_made_not_by_id() {
    let mut state = State::default();
    for id in ["net_c", "net_a", "net_b"] {
        let Ok(_) = state.put::<Networks>(virtax_cluster::proto::KeptNetwork {
            id: id.to_owned(),
            ..Default::default()
        });
    }
    let ids: Vec<String> = listed(&state, &ListRequest::default(), &Figures::default())
        .into_iter()
        .map(|network| network.id)
        .collect();
    assert_eq!(ids, ["net_c", "net_a", "net_b"]);
}

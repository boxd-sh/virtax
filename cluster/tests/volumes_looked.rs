//! What a control node answers of the volumes, after every change of the
//! same_state logs at every rules number, must be what the plain walk of
//! the state's lists answers: every volume, those of each disk and those of
//! each layer, each with its chain's layers live or frozen, whole or not,
//! and the places that name them.

#![allow(deprecated, reason = "the oracle reads the pool's places whole")]

#[path = "same_state/generator.rs"]
mod generator;

use virtax_cluster::apply::{apply_to, volumes_looked};
use virtax_cluster::proto::{self, chain_layer::Is, segment::Use, volumes_request::Of};
use virtax_cluster::state::{LayerKey, Layers, State, Volumes};
use virtax_machine::proto as model;

const STEPS: usize = 1_500;
const SEEDS: [u64; 9] = [1, 2, 3, 4, 5, 6, 7, 8, 9];
const RULES: [u32; 4] = [1, 2, 3, 4];

fn disk_layer(name: &str) -> proto::StoredLayerName {
    proto::StoredLayerName {
        name: Some(proto::stored_layer_name::Name::Disk(String::from(name))),
    }
}

/// The answer as the walk of every list gives it.
fn walked(state: &State, of: Option<&Of>) -> Vec<proto::VolumeLook> {
    let rest = state.rest();
    let named = |layer: &proto::StoredLayerName| {
        rest.segments
            .iter()
            .filter(|segment| match &segment.r#use {
                Some(Use::Held(held)) => held.layer.as_ref() == Some(layer),
                Some(Use::Sealed(sealed)) => sealed.layer.as_ref() == Some(layer),
                _ => false,
            })
            .count()
    };
    state
        .table::<Volumes>()
        .in_order()
        .filter(|volume| match of {
            None => true,
            Some(Of::Disk(disk)) => volume.name == *disk,
            Some(Of::Layer(layer)) => volume.chain.iter().any(|known| known.layer == *layer),
        })
        .map(|volume| proto::VolumeLook {
            name: volume.name.clone(),
            open: volume.open.clone(),
            held: volume.held.clone(),
            chain: volume
                .chain
                .iter()
                .map(|known| {
                    let name = disk_layer(&known.layer);
                    proto::LayerLook {
                        layer: known.layer.clone(),
                        live: known.is() == Is::Live,
                        whole: state
                            .table::<Layers>()
                            .get(&LayerKey::named(&name))
                            .is_some_and(|stored| stored.whole),
                        segments: u32::try_from(named(&name)).expect("a count of places"),
                    }
                })
                .collect(),
        })
        .collect()
}

/// Every question an operator can ask of `state`: all, each disk, each
/// layer a chain names, and a disk and a layer no volume has. They are all
/// asked after every 25th change and the last; after the others, all only.
fn questions(state: &State) -> Vec<Option<Of>> {
    let volumes = state.table::<Volumes>();
    let mut asked = vec![
        None,
        Some(Of::Disk(String::from("no-such-disk"))),
        Some(Of::Layer(String::from("no-such-layer"))),
    ];
    let mut layers = std::collections::BTreeSet::new();
    for volume in volumes.in_order() {
        asked.push(Some(Of::Disk(volume.name.clone())));
        layers.extend(volume.chain.iter().map(|known| known.layer.clone()));
    }
    asked.extend(layers.into_iter().map(|layer| Some(Of::Layer(layer))));
    asked
}

#[test]
fn every_volume_looked_at_is_answered_as_the_walk_of_the_lists_answers_it() {
    let asked: usize = std::thread::scope(|scope| {
        let runs: Vec<_> = SEEDS
            .iter()
            .flat_map(|&seed| RULES.iter().map(move |&rules| (seed, rules)))
            .map(|(seed, rules)| {
                scope.spawn(move || {
                    let steps = if seed == 9 { 0 } else { STEPS };
                    let mut state = State::decode(&generator::start(rules, seed))
                        .expect("a start the harness wrote reads");
                    let mut asked = 0;
                    let log = generator::generated(seed, steps);
                    let changes = log.len();
                    for (at, change) in log.into_iter().enumerate() {
                        let _ = apply_to(&mut state, change);
                        let every = if at % 25 == 0 || at + 1 == changes {
                            questions(&state)
                        } else {
                            vec![None]
                        };
                        for of in every {
                            assert_eq!(
                                volumes_looked(&state, of.as_ref()),
                                walked(&state, of.as_ref()),
                                "seed {seed}, rules {rules}, change {at}, asked {of:?}"
                            );
                            asked += 1;
                        }
                    }
                    asked
                })
            })
            .collect();
        runs.into_iter()
            .map(|run| run.join().expect("a run ends"))
            .sum()
    });
    assert!(asked > 50_000, "only {asked} questions were asked");
}

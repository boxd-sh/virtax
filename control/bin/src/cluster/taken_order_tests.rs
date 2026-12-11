//! Nothing about the order of things is on the control API: the numbers the
//! cluster keeps of it from rules 5 are kept beside the things, no answer
//! can carry one, and every answer is what it was below rules 5.

use std::collections::BTreeSet;

use protox::prost_reflect::{DescriptorPool, Kind, MessageDescriptor};

/// Every message of the virtax packages an answer of the control API can
/// carry, by full name, with the services' answers and all they reach.
fn answered() -> (DescriptorPool, BTreeSet<String>) {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let roots = [
        manifest.join("../api/proto"),
        manifest.join("../../machine/proto"),
        manifest.join("../../cluster/proto"),
    ];
    let files: Vec<String> = std::fs::read_dir(manifest.join("../api/proto/virtax/control"))
        .expect("the control API's protos")
        .map(|entry| {
            format!(
                "virtax/control/{}",
                entry.expect("an entry").file_name().to_string_lossy()
            )
        })
        .filter(|file| file.ends_with(".proto"))
        .collect();
    let pool = protox::Compiler::new(roots)
        .expect("the roots")
        .include_imports(true)
        .open_files(files)
        .expect("the control API compiles")
        .descriptor_pool();
    let mut seen = BTreeSet::new();
    let mut left: Vec<MessageDescriptor> = pool
        .services()
        .filter(|service| service.package_name().starts_with("virtax.control"))
        .flat_map(|service| {
            service
                .methods()
                .map(|method| method.output())
                .collect::<Vec<_>>()
        })
        .collect();
    while let Some(message) = left.pop() {
        if !seen.insert(message.full_name().to_owned()) {
            continue;
        }
        for field in message.fields() {
            if let Kind::Message(reached) = field.kind() {
                left.push(reached);
            }
        }
    }
    (pool, seen)
}

/// The messages the cluster keeps the order of things in, beside them.
const KEPT_BESIDE: &[&str] = &["virtax.cluster.TakenIn", "virtax.cluster.Counter"];

/// Words a field that carries an order would be named by.
const ORDER_WORDS: &[&str] = &[
    "number", "numbers", "order", "ordered", "taken", "rank", "joined", "joining", "seq",
    "sequence", "position", "index", "serial", "counted",
];

/// Fields of an answer named by one of [`ORDER_WORDS`] that carry no order
/// of things, each with why.
const NOT_AN_ORDER: &[(&str, &str)] = &[(
    "virtax.control.cluster.Event.node_joined",
    "what happened: a node joined; not where a thing stands",
)];

/// No message an answer of the control API can carry is one the cluster
/// keeps the order of things in, or has a field named for an order: a
/// number added to a thing's message (a member's joining, a machine's
/// making) fails here before it can reach an SDK, a command or a screen.
#[test]
fn no_answer_of_the_control_api_carries_the_order_of_things() {
    let (pool, answered) = answered();
    assert!(
        answered.contains("virtax.cluster.Member"),
        "the nodes list answers members"
    );
    let mut carried = Vec::new();
    for name in &answered {
        if KEPT_BESIDE.contains(&name.as_str()) {
            carried.push(name.clone());
        }
        let message = pool.get_message_by_name(name).expect("a message");
        for field in message.fields() {
            let full = format!("{name}.{}", field.name());
            let named = field
                .name()
                .split('_')
                .any(|word| ORDER_WORDS.contains(&word));
            if named && !NOT_AN_ORDER.iter().any(|(allowed, _)| *allowed == full) {
                carried.push(full);
            }
        }
    }
    assert!(
        carried.is_empty(),
        "answers carry an order of things: {carried:?}"
    );
    for (allowed, _) in NOT_AN_ORDER {
        let (message, field) = allowed.rsplit_once('.').expect("a message and a field");
        assert!(
            answered.contains(message)
                && pool
                    .get_message_by_name(message)
                    .is_some_and(|message| message.get_field_by_name(field).is_some()),
            "{allowed} is allowed but no answer has it any more"
        );
    }
}

fn worker(name: &str) -> virtax_cluster::proto::Member {
    use virtax_cluster::proto;
    proto::Member {
        node: Some(proto::Learner {
            kind: Some(proto::learner::Kind::Worker(proto::Worker {
                name: name.into(),
                at: format!("10.0.0.{}", name.len()),
            })),
        }),
        ..Default::default()
    }
}

fn nodes(state: &virtax_cluster::state::State) -> Vec<u8> {
    use prost::Message;
    super::given(state)
        .iter()
        .flat_map(Message::encode_length_delimited_to_vec)
        .collect()
}

/// The nodes list, as the handler answers it from the node's state, is the
/// same bytes in a cluster raised to rules 5 as in one that stayed at
/// rules 4, through the same joins and leaves: the nodes in the order they
/// joined in, though the members stand by name from the raise.
#[test]
fn the_nodes_list_answers_the_same_bytes_across_the_raise() {
    use virtax_cluster::proto;
    use virtax_cluster::state::{Members, State};
    let mut below = State::from(proto::State {
        rules: 4,
        ..Default::default()
    });
    for name in ["w2", "w3", "w1"] {
        let Ok(_) = below.put::<Members>(worker(name));
    }
    let mut raised = below.clone();
    virtax_cluster::rules::fifth::raised(&mut raised);
    assert!(virtax_cluster::rules::fifth(&raised));
    assert_eq!(nodes(&raised), nodes(&below));
    for state in [&mut below, &mut raised] {
        let _ = state.delete::<Members>(&String::from("w2"));
        let Ok(_) = state.put::<Members>(worker("w0"));
        let Ok(_) = state.put::<Members>(worker("w2"));
    }
    let names: Vec<String> = super::given(&raised)
        .iter()
        .map(|member| super::member_name(member).to_owned())
        .collect();
    assert_eq!(names, ["w3", "w1", "w0", "w2"]);
    assert_eq!(nodes(&raised), nodes(&below));
}

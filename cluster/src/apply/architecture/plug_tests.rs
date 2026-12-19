//! A device plugged into or taken from an arm64 machine: only while it is
//! stopped (NoPlugThere).

use super::*;

fn plugged(state: &mut State, machine: &str, block: &str, disk: &str) -> Outcome {
    apply_to(
        state,
        change(Change::PlugDevice(proto::PlugDevice {
            machine: String::from(machine),
            device: Some(proto::NewDevice {
                kind: Some(proto::new_device::Kind::Block(model::BlockDevice {
                    name: String::from(block),
                    disk: String::from(disk),
                    mount_at: None,
                })),
            }),
        })),
    )
}

fn unplugged(state: &mut State, machine: &str, block: &str) -> Outcome {
    apply_to(
        state,
        change(Change::UnplugDevice(proto::UnplugDevice {
            machine: String::from(machine),
            name: String::from(block),
        })),
    )
}

fn reported(state: &mut State, machine: &str, to: Phase, on: &str) {
    let _ = apply_to(
        state,
        change(Change::Reported(proto::Reported {
            reported: Some(proto::reported::Reported::Transition(proto::Transition {
                machine: String::from(machine),
                to: to as i32,
                on: String::from(on),
            })),
            ..Default::default()
        })),
    );
}

fn stop(state: &mut State, machine: &str) {
    let _ = apply_to(
        state,
        change(Change::StopMachine(proto::StopMachine {
            machine: String::from(machine),
            force: false,
            grace: 10,
        })),
    );
}

fn start(state: &mut State, machine: &str) {
    let _ = apply_to(
        state,
        change(Change::StartMachine(proto::StartMachine {
            machine: String::from(machine),
            on: String::new(),
        })),
    );
}

fn no_plug_there(outcome: &Outcome) {
    let refusal = refused(outcome);
    assert_eq!(
        refusal.detail_type, "virtax.machine.NoPlugThere",
        "{refusal:?}"
    );
    assert_eq!(refusal.code(), tonic::Code::Unavailable);
    assert_eq!(
        refusal.reason,
        "a device is not plugged into or taken from an arm64 machine while it runs yet"
    );
    let detail: model::NoPlugThere = refusal.decode().expect("its detail");
    assert_eq!(detail.architecture, ARM);
}

fn machine(state: &State, id: &str) -> proto::Placed {
    state
        .table::<Machines>()
        .get(&String::from(id))
        .cloned()
        .expect("the machine")
}

#[test]
fn an_arm64_machine_that_runs_or_is_asked_to_neither_takes_nor_gives_up_a_device_and_nothing_changes()
 {
    let mut state = at(8);
    worker(&mut state, "w-arm", ARM);
    image_disk(&mut state, "dsk-arm", Some(ARM));
    empty_disk(&mut state, "dsk-data");
    done::<proto::Placed>(&oci(&mut state, "m-1", "dsk-arm", ""));
    no_plug_there(&plugged(&mut state, "m-1", "data", "dsk-data"));
    reported(&mut state, "m-1", Phase::Running, "w-arm");
    stop(&mut state, "m-1");
    reported(&mut state, "m-1", Phase::Stopped, "w-arm");
    done::<proto::Placed>(&plugged(&mut state, "m-1", "data", "dsk-data"));
    start(&mut state, "m-1");
    reported(&mut state, "m-1", Phase::Running, "w-arm");
    let before = machine(&state, "m-1");

    empty_disk(&mut state, "dsk-more");
    no_plug_there(&plugged(&mut state, "m-1", "more", "dsk-more"));
    no_plug_there(&unplugged(&mut state, "m-1", "data"));
    assert_eq!(machine(&state, "m-1"), before, "nothing is changed");

    reported(&mut state, "m-1", Phase::Paused, "w-arm");
    no_plug_there(&plugged(&mut state, "m-1", "more", "dsk-more"));
    no_plug_there(&unplugged(&mut state, "m-1", "data"));
}

#[test]
fn an_arm64_machine_asked_to_stop_takes_no_device_until_it_has_stopped_and_then_does() {
    let mut state = at(8);
    worker(&mut state, "w-arm", ARM);
    image_disk(&mut state, "dsk-arm", Some(ARM));
    empty_disk(&mut state, "dsk-data");
    done::<proto::Placed>(&oci(&mut state, "m-1", "dsk-arm", ""));
    reported(&mut state, "m-1", Phase::Running, "w-arm");
    stop(&mut state, "m-1");
    no_plug_there(&plugged(&mut state, "m-1", "data", "dsk-data"));
    reported(&mut state, "m-1", Phase::Stopped, "w-arm");
    let taken: proto::Placed = done(&plugged(&mut state, "m-1", "data", "dsk-data"));
    assert!(
        taken
            .shape
            .iter()
            .flat_map(|shape| &shape.devices)
            .any(|device| matches!(&device.kind, Some(model::device::Kind::Block(block)) if block.name == "data"))
    );
    done::<proto::Placed>(&unplugged(&mut state, "m-1", "data"));
}

#[test]
fn an_x86_64_machine_that_runs_takes_and_gives_up_a_device_as_before() {
    let mut state = at(8);
    worker(&mut state, "w-x86", X86);
    image_disk(&mut state, "dsk-x86", None);
    empty_disk(&mut state, "dsk-data");
    done::<proto::Placed>(&oci(&mut state, "m-1", "dsk-x86", ""));
    reported(&mut state, "m-1", Phase::Running, "w-x86");
    done::<proto::Placed>(&plugged(&mut state, "m-1", "data", "dsk-data"));
    done::<proto::Placed>(&unplugged(&mut state, "m-1", "data"));
}

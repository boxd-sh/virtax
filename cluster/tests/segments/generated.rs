//! A long log of the changes that read and write the pool's places, made
//! from a seed: grants with more places and places granted twice, wholes and
//! kept states with and without their places, freezes, give-backs of real
//! grants, what a worker's storage keeps, memory regions and points taken,
//! copies, captures, stops, hibernations, moves (switched, moved from a
//! point, brought back), removals of disks, points and machines, drops, and
//! workers leaving and joining. Included by the tests that apply it.

use super::{C, Change, Reported, model, proto};

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % sides
    }

    fn chance(&mut self) -> bool {
        self.roll(2) == 0
    }

    fn pick<'a>(&mut self, from: &'a [&'a str]) -> &'a str {
        from[self.roll(from.len() as u64) as usize]
    }
}

const WORKERS: [&str; 3] = ["w1", "w2", "w3"];
const POOLS: [&str; 2] = ["storage-1", "storage-2"];
/// Places are drawn from few, so that they are granted again, freed and
/// granted again, and sometimes named twice.
const PLACES: u64 = 40;
/// A piece of a pool volume as the cluster hands room, 64 GiB.
const PIECE: u64 = 64 << 30;

fn disk_layer(name: &str) -> proto::StoredLayerName {
    proto::StoredLayerName {
        name: Some(proto::stored_layer_name::Name::Disk(String::from(name))),
    }
}

fn memory_layer(name: &str) -> proto::StoredLayerName {
    proto::StoredLayerName {
        name: Some(proto::stored_layer_name::Name::Memory(String::from(name))),
    }
}

fn state_layer(point: &str) -> proto::StoredLayerName {
    proto::StoredLayerName {
        name: Some(proto::stored_layer_name::Name::State(String::from(point))),
    }
}

struct Log {
    changes: Vec<Change>,
    sequence: u64,
    disks: u64,
    machines: u64,
    dice: Dice,
    /// Every grant made: who, to which layer, of which places.
    granted: Vec<(String, proto::StoredLayerName, Vec<proto::Segment>)>,
    /// Every machine made running: its name, its disk and its worker.
    running: Vec<(String, String, String)>,
}

impl Log {
    fn push(&mut self, change: C) {
        self.changes.push(Change {
            change: Some(change),
        });
    }

    fn report(&mut self, reported: Reported) {
        self.push(C::Reported(proto::Reported {
            reported: Some(reported),
            ..Default::default()
        }));
    }

    /// A report stamped by `by`, its next sequence.
    fn stamped(&mut self, by: &str, reported: Reported, made_of: Option<proto::Places>) {
        self.sequence += 1;
        self.push(C::Reported(proto::Reported {
            reported: Some(reported),
            by: String::from(by),
            incarnation: 1,
            sequence: self.sequence,
            made_of,
        }));
    }

    fn place(&mut self) -> proto::Segment {
        let on = self.dice.pick(&POOLS);
        proto::Segment {
            on: String::from(on),
            at: (self.dice.roll(PLACES) << 26) + self.dice.roll(3) * PIECE,
            r#use: None,
        }
    }

    fn at(place: &proto::Segment) -> proto::SegmentAt {
        proto::SegmentAt {
            on: place.on.clone(),
            at: place.at,
        }
    }

    fn worker(&mut self) -> &'static str {
        WORKERS[self.dice.roll(WORKERS.len() as u64) as usize]
    }

    fn some_disk(&mut self) -> String {
        format!("d{}", self.dice.roll(self.disks.max(1)))
    }

    fn some_machine(&mut self) -> String {
        format!("m{}", self.dice.roll(self.machines.max(1)))
    }

    fn some_point(&mut self) -> String {
        format!(
            "p{}-{}",
            self.dice.roll(self.machines.max(1)),
            self.dice.roll(3)
        )
    }

    /// A layer of some kind, of a disk, a machine's memory or a point, that
    /// the state may or may not know.
    fn some_layer(&mut self) -> proto::StoredLayerName {
        match self.dice.roll(6) {
            0 => {
                let disk = self.some_disk();
                disk_layer(&format!("{disk}-base"))
            }
            1 | 2 => {
                let disk = self.some_disk();
                disk_layer(&format!("{disk}-live"))
            }
            3 => {
                let machine = self.some_machine();
                memory_layer(&format!("{machine}-mem{}", self.dice.roll(3)))
            }
            4 => {
                let point = self.some_point();
                state_layer(&point)
            }
            _ => disk_layer(&format!("stray{}", self.dice.roll(4))),
        }
    }

    /// Grants `layer` to `by` at one place and now and then more, a place
    /// sometimes named twice.
    fn grant(&mut self, layer: proto::StoredLayerName, by: &str) -> Vec<proto::Segment> {
        let first = self.place();
        let mut also = Vec::new();
        for _ in 0..self.dice.roll(4) {
            also.push(self.place());
        }
        if self.dice.roll(10) == 0 {
            also.push(first.clone());
        }
        let stamped = self.dice.roll(3) != 0;
        let granted = proto::reported::Granted {
            granted: Some(first.clone()),
            to: Some(layer),
            by: String::from(by),
            also: also.clone(),
        };
        let layer = granted.to.clone().expect("a layer");
        match stamped {
            true => self.stamped(by, Reported::Granted(granted), None),
            false => self.report(Reported::Granted(granted)),
        }
        let places: Vec<proto::Segment> = std::iter::once(first).chain(also).collect();
        self.granted.push((String::from(by), layer, places.clone()));
        places
    }

    /// `by` tells `told` of `layer`, naming `written` as the dice say: all
    /// of it, more, a place of another, or nothing.
    fn told(
        &mut self,
        by: &str,
        told: Reported,
        layer: proto::StoredLayerName,
        written: &[proto::Segment],
    ) {
        if self.dice.chance() {
            self.grant(layer, by);
        }
        let mut named: Vec<proto::SegmentAt> = written.iter().map(Log::at).collect();
        if self.dice.roll(6) == 0 {
            let stray = self.place();
            named.push(Log::at(&stray));
        }
        if self.dice.roll(8) == 0 {
            named.pop();
        }
        let made_of = (self.dice.roll(4) != 0).then_some(proto::Places { places: named });
        match self.dice.roll(5) {
            0 => self.report(told),
            _ => self.stamped(by, told, made_of),
        }
    }

    fn transition(&mut self, machine: &str, to: model::Phase, on: &str) {
        self.report(Reported::Transition(proto::Transition {
            machine: String::from(machine),
            to: to as i32,
            on: String::from(on),
        }));
    }

    /// A new disk and a machine running on it, on a worker the dice pick.
    fn running(&mut self) {
        let i = self.disks;
        self.disks += 1;
        let m = self.machines;
        self.machines += 1;
        let disk = format!("d{i}");
        let on = self.worker();
        self.push(C::CreateDisk(proto::CreateDisk {
            id: disk.clone(),
            made: None,
            size: 1 << 30,
            described: None,
            live: format!("{disk}-live"),
            base: format!("{disk}-base"),
        }));
        let base = self.grant(disk_layer(&format!("{disk}-base")), on);
        self.told(
            on,
            Reported::Whole(disk_layer(&format!("{disk}-base"))),
            disk_layer(&format!("{disk}-base")),
            &base,
        );
        self.report(Reported::Ready(proto::ReadyDisk {
            disk: disk.clone(),
            size: 0,
            says: None,
        }));
        self.push(C::CreateMachine(proto::CreateMachine {
            id: format!("m{m}"),
            made: None,
            start: Some(model::Start {
                from: Some(model::start::From::Efi(model::FromEfi {
                    disk: disk.clone(),
                    size: Some(model::Size {
                        cpus: 1,
                        memory: 1 << 30,
                        most: None,
                    }),
                })),
            }),
            described: None,
            devices: vec![proto::NewDevice {
                kind: Some(proto::new_device::Kind::Net(proto::NewNet {
                    name: String::from("eth0"),
                    network: String::from("n1"),
                    address: format!("10.1.{}.{}", m / 200, 2 + m % 200),
                    ..Default::default()
                })),
            }],
            on: String::from(on),
        }));
        self.transition(&format!("m{m}"), model::Phase::Running, on);
        self.grant(disk_layer(&format!("{disk}-live")), on);
        self.running.push((format!("m{m}"), disk, String::from(on)));
    }

    /// A machine made running captured, its point taken with a memory
    /// layer, its state granted places and told kept, naming them as the
    /// dice say.
    fn kept(&mut self) {
        if self.running.is_empty() {
            return;
        }
        let at = self.dice.roll(self.running.len() as u64) as usize;
        let (machine, _, on) = self.running[at].clone();
        let point = format!(
            "{}-k{}",
            machine.replacen('m', "p", 1),
            self.dice.roll(1_000)
        );
        self.push(C::CaptureMachine(proto::CaptureMachine {
            machine: machine.clone(),
            point: point.clone(),
            disks: vec![proto::CapturedDisk {
                name: String::from("boot"),
                disk: format!("{point}-boot"),
                live: format!("{point}-live"),
            }],
            ..Default::default()
        }));
        let memory = format!("{machine}-mem{}", self.dice.roll(3));
        self.grant(memory_layer(&memory), &on);
        self.report(Reported::Taken(proto::TakenHere {
            point: point.clone(),
            of: Some(proto::Taken {
                memory: vec![proto::MemoryRegion {
                    at: 0,
                    size: 1 << 30,
                    layers: vec![memory],
                }],
                disks: Vec::new(),
            }),
            machine: String::new(),
        }));
        let written = self.grant(state_layer(&point), &on);
        self.told(
            &on,
            Reported::Kept(point.clone()),
            state_layer(&point),
            &written,
        );
    }

    /// A grant made before, given back in part, by whom it was granted to.
    fn give_back(&mut self) {
        if self.granted.is_empty() {
            return;
        }
        let at = self.dice.roll(self.granted.len() as u64) as usize;
        let (node, layer, places) = self.granted[at].clone();
        let mut segments: Vec<proto::SegmentAt> = places
            .iter()
            .filter(|_| self.dice.roll(3) != 0)
            .map(Log::at)
            .collect();
        if self.dice.roll(5) == 0 {
            let stray = self.place();
            segments.push(Log::at(&stray));
        }
        self.report(Reported::GivenBack(proto::reported::GivenBack {
            layer: Some(layer),
            segments,
            node,
        }));
    }

    /// A machine made running moved to another worker: switched with its
    /// disk's live places, and then running there or brought back; or
    /// captured, its point taken, and moved from that point.
    fn moving(&mut self) {
        if self.running.is_empty() {
            return;
        }
        let at = self.dice.roll(self.running.len() as u64) as usize;
        let (machine, disk, from) = self.running[at].clone();
        let to = String::from(self.worker());
        if self.dice.chance() {
            self.push(C::MoveMachine(proto::MoveMachine {
                machine: machine.clone(),
                to: to.clone(),
                held_still_at_most: None,
            }));
            let live = disk_layer(&format!("{disk}-live"));
            let held: Vec<proto::Segment> = self
                .granted
                .iter()
                .filter(|(by, layer, _)| *by == from && *layer == live)
                .flat_map(|(_, _, places)| places.iter().cloned())
                .collect();
            self.push(C::Switch(proto::Switch {
                machine: machine.clone(),
                from: from.clone(),
                to: to.clone(),
                volumes: vec![proto::switch::Volume {
                    volume: disk.clone(),
                    live: format!("{disk}-live"),
                    end: 4096,
                    sequence: 1,
                    held,
                }],
                incarnation: 0,
                sequence: 0,
            }));
            match self.dice.roll(3) {
                0 => self.push(C::BringBack(proto::BringBack {
                    machine: machine.clone(),
                })),
                _ => {
                    self.transition(&machine, model::Phase::Running, &to);
                    self.running[at].2 = to;
                }
            }
        } else {
            let point = format!("{}-{}", machine.replacen('m', "p", 1), self.dice.roll(3));
            self.push(C::CaptureMachine(proto::CaptureMachine {
                machine: machine.clone(),
                point: point.clone(),
                disks: vec![proto::CapturedDisk {
                    name: String::from("boot"),
                    disk: format!("{point}-boot"),
                    live: format!("{point}-live"),
                }],
                ..Default::default()
            }));
            let memory = format!("{machine}-mem{}", self.dice.roll(3));
            self.grant(memory_layer(&memory), &from);
            self.report(Reported::Taken(proto::TakenHere {
                point: point.clone(),
                of: Some(proto::Taken {
                    memory: vec![proto::MemoryRegion {
                        at: 0,
                        size: 1 << 30,
                        layers: vec![memory],
                    }],
                    disks: Vec::new(),
                }),
                machine: String::new(),
            }));
            self.push(C::MoveMachine(proto::MoveMachine {
                machine: machine.clone(),
                to: to.clone(),
                held_still_at_most: None,
            }));
            self.report(Reported::Moved(proto::reported::Moved {
                machine,
                to: to.clone(),
                from: point,
            }));
            self.running[at].2 = to;
        }
    }

    /// One thing done to what the log has made so far, as the dice say.
    fn step(&mut self) {
        match self.dice.roll(29) {
            25 => {
                let node = self.worker();
                self.report(Reported::RoomWanted(proto::reported::RoomWanted {
                    node: String::from(node),
                }));
            }
            26 => {
                let node = self.worker();
                let pool = self.dice.pick(&POOLS);
                let piece = self.dice.roll(4);
                self.report(Reported::RoomGiven(proto::reported::RoomGiven {
                    node: String::from(node),
                    piece: Some(proto::PoolStretch {
                        pool: String::from(pool),
                        from: piece * PIECE,
                        to: (piece + 1) * PIECE,
                    }),
                }));
            }
            27 | 28 => self.kept(),
            22 => self.give_back(),
            23 | 24 => self.moving(),
            0 | 1 => self.running(),
            2..=4 => {
                let layer = self.some_layer();
                let by = self.worker();
                self.grant(layer, by);
            }
            5 | 6 => {
                let layer = self.some_layer();
                let by = self.worker();
                let written: Vec<proto::Segment> =
                    (0..self.dice.roll(3)).map(|_| self.place()).collect();
                let told = match (&layer.name, self.dice.roll(3)) {
                    (Some(proto::stored_layer_name::Name::State(point)), 0) => {
                        Reported::Kept(point.clone())
                    }
                    _ => Reported::Whole(layer.clone()),
                };
                self.told(by, told, layer, &written);
            }
            7 => {
                let disk = self.some_disk();
                let next = self.dice.roll(1_000);
                self.report(Reported::Frozen(proto::reported::Frozen {
                    frozen: disk.clone(),
                    live: format!("{disk}-live{next}"),
                }));
            }
            8 => {
                let layer = self.some_layer();
                let node = self.worker();
                let segments = (0..1 + self.dice.roll(4))
                    .map(|_| {
                        let place = self.place();
                        Log::at(&place)
                    })
                    .collect();
                self.report(Reported::GivenBack(proto::reported::GivenBack {
                    layer: Some(layer),
                    segments,
                    node: String::from(node),
                }));
            }
            9 => {
                let by = self.worker();
                let layers = (0..self.dice.roll(4)).map(|_| self.some_layer()).collect();
                let at = self.sequence.saturating_sub(self.dice.roll(5));
                self.sequence += 1;
                let sequence = self.sequence;
                self.push(C::Reported(proto::Reported {
                    reported: Some(Reported::Local(proto::reported::Local {
                        layers,
                        incarnation: 1,
                        sequence: at,
                    })),
                    by: String::from(by),
                    incarnation: 1,
                    sequence,
                    made_of: None,
                }));
            }
            10 => {
                let machine = self.some_machine();
                let layers = (0..1 + self.dice.roll(3))
                    .map(|step| format!("{machine}-mem{step}"))
                    .collect();
                self.report(Reported::Regions(proto::Regions {
                    machine,
                    are: vec![proto::MemoryRegion {
                        at: 0,
                        size: 1 << 30,
                        layers,
                    }],
                }));
            }
            11 => {
                let machine = self.some_machine();
                let point = format!("{}-{}", machine.replacen('m', "p", 1), self.dice.roll(3));
                self.push(C::CaptureMachine(proto::CaptureMachine {
                    machine: machine.clone(),
                    point: point.clone(),
                    disks: vec![proto::CapturedDisk {
                        name: String::from("boot"),
                        disk: format!("{point}-boot"),
                        live: format!("{point}-live"),
                    }],
                    ..Default::default()
                }));
                if self.dice.chance() {
                    let memory = self.dice.roll(3);
                    self.report(Reported::Taken(proto::TakenHere {
                        point: point.clone(),
                        of: Some(proto::Taken {
                            memory: vec![proto::MemoryRegion {
                                at: 0,
                                size: 1 << 30,
                                layers: vec![format!("{machine}-mem{memory}")],
                            }],
                            disks: Vec::new(),
                        }),
                        machine: String::new(),
                    }));
                }
            }
            12 => {
                let disk = self.some_disk();
                let (copy, live, source) = (
                    self.dice.roll(1_000),
                    self.dice.roll(1_000),
                    self.dice.roll(1_000),
                );
                self.push(C::CopyDisk(proto::CopyDisk {
                    id: format!("{disk}-copy{copy}"),
                    made: None,
                    disk: disk.clone(),
                    described: None,
                    live: format!("{disk}-copylive{live}"),
                    source_live: format!("{disk}-live{source}"),
                }));
            }
            13 => {
                let machine = self.some_machine();
                let on = self.worker();
                match self.dice.roll(3) {
                    0 => {
                        self.push(C::HibernateMachine(proto::HibernateMachine {
                            machine: machine.clone(),
                        }));
                        self.transition(&machine, model::Phase::Hibernated, on);
                    }
                    _ => {
                        self.push(C::StopMachine(proto::StopMachine {
                            machine: machine.clone(),
                            force: true,
                            grace: 0,
                        }));
                        self.transition(&machine, model::Phase::Stopped, on);
                    }
                }
            }
            14 => {
                let machine = self.some_machine();
                let from = self.worker();
                let to = self.worker();
                self.push(C::MoveMachine(proto::MoveMachine {
                    machine: machine.clone(),
                    to: String::from(to),
                    held_still_at_most: None,
                }));
                match self.dice.roll(3) {
                    0 => {
                        let point = self.some_point();
                        self.report(Reported::Moved(proto::reported::Moved {
                            machine,
                            to: String::from(to),
                            from: point,
                        }));
                    }
                    1 => {
                        let disk = self.some_disk();
                        let held = (0..self.dice.roll(3)).map(|_| self.place()).collect();
                        self.push(C::Switch(proto::Switch {
                            machine,
                            from: String::from(from),
                            to: String::from(to),
                            volumes: vec![proto::switch::Volume {
                                volume: disk.clone(),
                                live: format!("{disk}-live"),
                                end: 4096,
                                sequence: 1,
                                held,
                            }],
                            incarnation: 0,
                            sequence: 0,
                        }));
                    }
                    _ => self.push(C::BringBack(proto::BringBack { machine })),
                }
            }
            15 => {
                let disk = self.some_disk();
                self.push(C::RemoveDisk(proto::RemoveDisk { disk }));
            }
            16 => {
                let machine = self.some_machine();
                self.push(C::RemoveMachine(proto::RemoveMachine { machine }));
            }
            17 => {
                let point = self.some_point();
                self.push(C::RemovePoint(proto::RemovePoint { point }));
            }
            18 => {
                let node = self.worker();
                let disks = (0..1 + self.dice.roll(2))
                    .map(|_| self.some_disk())
                    .collect();
                self.report(Reported::Dropped(proto::reported::Dropped {
                    node: String::from(node),
                    volumes: disks,
                }));
            }
            19 => {
                let node = self.worker();
                match self.dice.roll(4) {
                    0 => {
                        self.push(C::Drain(proto::DrainNode {
                            node: String::from(node),
                        }));
                        self.push(C::Leave(proto::LeaveNode {
                            node: String::from(node),
                        }));
                    }
                    _ => self.join(node),
                }
            }
            20 => {
                let machine = self.some_machine();
                let on = self.worker();
                self.transition(&machine, model::Phase::Running, on);
            }
            _ => {
                let disk = self.some_disk();
                let ready = proto::ReadyDisk {
                    disk,
                    size: 0,
                    says: None,
                };
                self.report(Reported::Ready(ready));
            }
        }
    }

    fn join(&mut self, name: &str) {
        let at = WORKERS
            .iter()
            .position(|worker| *worker == name)
            .unwrap_or(0);
        self.push(C::Join(proto::JoinNode {
            name: String::from(name),
            at: format!("10.0.0.{}", 1 + at),
            kind: proto::NodeKind::Worker as i32,
            applies: Some(proto::Applies { from: 1, to: 4 }),
        }));
        self.push(C::Health(proto::FoundHealth {
            node: String::from(name),
            found: proto::Found::Alive as i32,
        }));
    }
}

/// The log of `seed`: workers joined, a network, then `steps` things done.
pub fn generated(seed: u64, steps: usize) -> Vec<Change> {
    let mut log = Log {
        changes: Vec::new(),
        sequence: 0,
        disks: 0,
        machines: 0,
        dice: Dice(seed),
        granted: Vec::new(),
        running: Vec::new(),
    };
    for worker in WORKERS {
        log.join(worker);
    }
    for (worker, segment) in WORKERS.iter().zip([64 << 20, 64 << 20, 128 << 20]) {
        log.push(C::Capacity(proto::Capacity {
            node: String::from(*worker),
            cpus: 4096,
            memory_total: 64 << 40,
            segment,
            volumes: POOLS
                .iter()
                .map(|pool| proto::PoolSeen {
                    pool: String::from(*pool),
                    size: 4 << 40,
                })
                .collect(),
            ..Default::default()
        }));
        log.report(Reported::RoomWanted(proto::reported::RoomWanted {
            node: String::from(*worker),
        }));
    }
    log.push(C::CreateNetwork(proto::CreateNetwork {
        id: String::from("n1"),
        made: None,
        described: None,
        range: None,
    }));
    for _ in 0..steps {
        log.step();
    }
    log.changes
}

/// A state to start a log from that apply never makes itself: places listed
/// twice, and places held by a worker that is not a member.
pub fn seeded(seed: u64, rules: u32) -> proto::State {
    let mut dice = Dice(seed ^ 0x5eed);
    let mut segments = Vec::new();
    for at in 0..24u64 {
        let on = String::from(dice.pick(&POOLS));
        let place = (dice.roll(PLACES) << 26) + dice.roll(2) * PIECE;
        let layer = match dice.roll(3) {
            0 => disk_layer(&format!("d{}-live", dice.roll(4))),
            1 => memory_layer(&format!("m{}-mem{}", dice.roll(4), dice.roll(3))),
            _ => state_layer(&format!("p{}-{}", dice.roll(4), dice.roll(3))),
        };
        let by = match at % 4 {
            0 => "w9",
            _ => WORKERS[dice.roll(3) as usize],
        };
        let held = proto::segment::Use::Held(proto::segment::Held {
            by: String::from(by),
            layer: Some(layer),
            incarnation: 1,
            sequence: dice.roll(5),
        });
        segments.push(proto::Segment {
            on: on.clone(),
            at: place,
            r#use: Some(held.clone()),
        });
        if at % 3 == 0 {
            segments.push(proto::Segment {
                on,
                at: place,
                r#use: Some(match dice.chance() {
                    true => held,
                    false => proto::segment::Use::Free(proto::segment::Free {}),
                }),
            });
        }
    }
    proto::State {
        rules,
        segments,
        ..Default::default()
    }
}

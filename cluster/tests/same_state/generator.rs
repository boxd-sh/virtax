//! Long logs of every kind of change, generated from a seed: what the pool
//! is told and asked (grants, wholes and kept states with and without their
//! places, freezes, give-backs, what a worker's storage keeps, memory and
//! points taken, copies, captures, moves and switches), and everything else
//! the cluster keeps: nodes joining, draining, held and leaving, networks,
//! disks and images, machines through every phase and alteration, points,
//! secret stores, keys, sign-ins, sessions and pairings, ports, gateways,
//! hosts, zones and their records, registry credentials, the cluster's own
//! names, held addresses and raises of the rules.

use super::{model, proto};
use proto::{Change, change::Change as C, reported::Reported};

struct Dice(std::cell::Cell<u64>);

impl Dice {
    fn roll(&self, sides: u64) -> u64 {
        let next = self
            .0
            .get()
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0.set(next);
        (next >> 33) % sides
    }

    fn chance(&self) -> bool {
        self.roll(2) == 0
    }

    fn pick<'a>(&self, from: &'a [&'a str]) -> &'a str {
        from[self.roll(from.len() as u64) as usize]
    }
}

const WORKERS: [&str; 3] = ["w1", "w2", "w3"];
const POOLS: [&str; 2] = ["storage-1", "storage-2"];
/// Places are drawn from few, so that they are granted again, freed and
/// granted again, and sometimes named twice.
const PLACES: u64 = 40;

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
    /// How many of each other thing were made: networks, stores, keys,
    /// people, zones, hosts, ports, gateways, credentials, images.
    made: [u64; 10],
    /// The time the next change is made at, in seconds.
    now: i64,
    /// Every disk asked to be made from an image, with the image.
    from_image: Vec<(String, u64)>,
    /// Every point a capture was asked for, with the worker it was taken on.
    captured: Vec<(String, String)>,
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
            at: self.dice.roll(PLACES) << 26,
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
        let size = Some(model::Size {
            cpus: 1,
            memory: 1 << 30,
            most: None,
        });
        let from = match self.dice.chance() {
            true => model::start::From::Efi(model::FromEfi {
                disk: disk.clone(),
                size,
            }),
            false => model::start::From::Oci(Box::new(model::FromOci {
                disk: disk.clone(),
                size,
                inside: Some(model::Inside {
                    run: Some(model::Run {
                        command: vec![String::from("/bin/sh")],
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
            })),
        };
        self.push(C::CreateMachine(proto::CreateMachine {
            id: format!("m{m}"),
            made: None,
            start: Some(model::Start { from: Some(from) }),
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
        let own = self.own_places(i, 0, 1 + self.dice.roll(3));
        self.grant_these(disk_layer(&format!("{disk}-live")), on, own);
        self.running.push((format!("m{m}"), disk, String::from(on)));
    }

    /// Places no other disk's are, for the live layer of disk `disk`: the
    /// `from`th to the `from + count`th, beyond the places drawn at random.
    fn own_places(&self, disk: u64, from: u64, count: u64) -> Vec<proto::Segment> {
        (from..from + count)
            .map(|at| proto::Segment {
                on: String::from(POOLS[(disk % 2) as usize]),
                at: ((1 << 12) + disk * 16 + at) << 26,
                r#use: None,
            })
            .collect()
    }

    /// Grants `layer` to `by` at `places`, stamped.
    fn grant_these(
        &mut self,
        layer: proto::StoredLayerName,
        by: &str,
        places: Vec<proto::Segment>,
    ) {
        let Some((first, also)) = places.split_first() else {
            return;
        };
        self.stamped(
            by,
            Reported::Granted(proto::reported::Granted {
                granted: Some(first.clone()),
                to: Some(layer.clone()),
                by: String::from(by),
                also: also.to_vec(),
            }),
            None,
        );
        self.granted.push((String::from(by), layer, places));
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
        let to = WORKERS
            .iter()
            .filter(|worker| **worker != from)
            .nth(self.dice.roll(2) as usize)
            .map_or_else(String::new, |worker| String::from(*worker));
        if self.dice.chance() {
            if self.dice.chance() {
                let other = String::from(to.as_str());
                let number = disk.trim_start_matches('d').parse::<u64>().unwrap_or(0);
                let theirs = self.own_places(number, 8, 1 + self.dice.roll(2));
                self.grant_these(disk_layer(&format!("{disk}-live")), &other, theirs);
            }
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
            let in_memory = self.grant(memory_layer(&memory), &from);
            self.report(Reported::Taken(proto::TakenHere {
                point: point.clone(),
                of: Some(proto::Taken {
                    memory: vec![proto::MemoryRegion {
                        at: 0,
                        size: 1 << 30,
                        layers: vec![memory.clone()],
                    }],
                    disks: Vec::new(),
                }),
                machine: String::new(),
            }));
            self.captured.push((point.clone(), from.clone()));
            let whole = self.dice.chance();
            if whole {
                let named = proto::Places {
                    places: in_memory.iter().map(Log::at).collect(),
                };
                self.stamped(&from, Reported::Whole(memory_layer(&memory)), Some(named));
            }
            if whole || self.dice.chance() {
                let live = disk_layer(&format!("{disk}-live"));
                let written: Vec<proto::Segment> = self
                    .granted
                    .iter()
                    .filter(|(by, layer, _)| *by == from && *layer == live)
                    .flat_map(|(_, _, places)| places.iter().cloned())
                    .collect();
                let named = proto::Places {
                    places: written.iter().map(Log::at).collect(),
                };
                self.stamped(&from, Reported::Whole(live), Some(named));
            }
            if whole || self.dice.chance() {
                let layer = state_layer(&point);
                let written = self.grant(layer.clone(), &from);
                self.told(&from, Reported::Kept(point.clone()), layer, &written);
            }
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
        self.now += 1 + self.dice.roll(90) as i64;
        if self.dice.roll(8) < 3 {
            self.other();
            return;
        }
        match self.dice.roll(25) {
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
                        ..Default::default()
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
                    ..Default::default()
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
                    _ => match self.dice.chance() {
                        true => self.push(C::BringBack(proto::BringBack { machine })),
                        false => self.report(Reported::Stayed(proto::reported::Stayed {
                            machine,
                            why: String::from("the destination refused"),
                            doing: proto::Doing::Move as i32,
                            at: self.time(),
                            ..Default::default()
                        })),
                    },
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
                let point = self.captured_point();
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
                    0 => self.push(C::Leave(proto::LeaveNode {
                        node: String::from(node),
                    })),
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
        dice: Dice(std::cell::Cell::new(seed)),
        granted: Vec::new(),
        running: Vec::new(),
        made: [0; 10],
        now: 1_765_000_000,
        from_image: Vec::new(),
        captured: Vec::new(),
    };
    for (at, worker) in WORKERS.iter().enumerate() {
        log.join(worker);
        log.push(C::Built(proto::Built {
            node: String::from(*worker),
            build: String::from("build0"),
            applies: Some(proto::Applies { from: 1, to: 4 }),
        }));
        log.push(C::Capacity(proto::Capacity {
            node: String::from(*worker),
            cpus: 64,
            memory_total: 512 << 30,
            memory_in_use: Some(0),
            segment: 64 << 20,
            pool: POOLS
                .iter()
                .map(|pool| proto::PoolStretch {
                    pool: String::from(*pool),
                    from: (at as u64) << 40,
                    to: (at as u64 + 1) << 40,
                })
                .collect(),
            volumes: POOLS
                .iter()
                .map(|pool| proto::PoolSeen {
                    pool: String::from(*pool),
                    size: 4 << 40,
                })
                .collect(),
            ..Default::default()
        }));
    }
    log.push(C::CreateNetwork(proto::CreateNetwork {
        id: String::from("n1"),
        made: None,
        described: None,
        range: None,
    }));
    log.waiting_for_room();
    log.leaving_with_places();
    log.room_over_free_places();
    log.gateway_on_held_addresses();
    for _ in 0..steps {
        log.step();
    }
    log.coverage();
    log.changes
}

const NETWORKS: usize = 0;
const STORES: usize = 1;
const KEYS: usize = 2;
const PEOPLE: usize = 3;
const ZONES: usize = 4;
const HOSTS: usize = 5;
const PORTS: usize = 6;
const GATEWAYS: usize = 7;
const CREDENTIALS: usize = 8;
const IMAGES: usize = 9;

impl Log {
    fn time(&self) -> Option<prost_types::Timestamp> {
        Some(prost_types::Timestamp {
            seconds: self.now,
            nanos: 0,
        })
    }

    fn later(&self, seconds: i64) -> Option<prost_types::Timestamp> {
        Some(prost_types::Timestamp {
            seconds: self.now + seconds,
            nanos: 0,
        })
    }

    /// A new thing of `kind`, by its number.
    fn another(&mut self, kind: usize) -> u64 {
        self.made[kind] += 1;
        self.made[kind] - 1
    }

    /// A thing of `kind` made before, or one never made.
    fn some(&mut self, kind: usize) -> u64 {
        self.dice.roll(self.made[kind] + 1)
    }

    fn described(&mut self) -> Option<model::Described> {
        let mut labels = std::collections::HashMap::new();
        for _ in 0..self.dice.roll(4) {
            labels.insert(
                format!("k{}", self.dice.roll(6)),
                format!("v{}", self.dice.roll(6)),
            );
        }
        Some(model::Described {
            name: self
                .dice
                .chance()
                .then(|| format!("name{}", self.dice.roll(20))),
            labels: Some(model::Labels { labels }),
            tags: Some(model::Tags {
                tags: (0..self.dice.roll(3))
                    .map(|tag| format!("t{tag}"))
                    .collect(),
            }),
        })
    }

    fn net(&mut self, name: &str) -> proto::NewNet {
        let network = self.some(NETWORKS);
        proto::NewNet {
            name: String::from(name),
            network: format!("n{network}"),
            address: format!("10.2.{}.{}", self.dice.roll(4), 2 + self.dice.roll(200)),
            ..Default::default()
        }
    }

    /// Something done that is not of the pool, as the dice say.
    fn other(&mut self) {
        match self.dice.roll(24) {
            0 => self.nodes(),
            1 => self.networks(),
            2 | 3 => self.disks(),
            4..=7 => self.machines(),
            8 => self.points(),
            9 => self.stores(),
            10 => self.keys(),
            11 => self.people(),
            12 => self.ports(),
            13 => self.gateways(),
            14 => self.hosts(),
            15 | 16 => self.zones(),
            17 => self.credentials(),
            18 => self.own_names(),
            19 => match self.dice.chance() {
                true => self.addresses(),
                false => self.room(),
            },
            20 => self.images(),
            21 => match self.dice.roll(3) {
                0 => self.acme(),
                _ => self.images(),
            },
            22 => match self.dice.roll(3) {
                0 => self.memory(),
                _ => self.burst(),
            },
            _ => self.raise(),
        }
    }

    fn nodes(&mut self) {
        let node = String::from(self.worker());
        if self.dice.roll(3) == 0 {
            self.extra();
            return;
        }
        match self.dice.roll(11) {
            0 => self.push(C::Drain(proto::DrainNode { node })),
            1 => self.push(C::Undrain(proto::UndrainNode { node })),
            2 => self.push(C::Exclude(proto::ExcludeNode { node })),
            3 => self.push(C::Include(proto::IncludeNode { node })),
            4 => self.push(C::Health(proto::FoundHealth {
                node,
                found: match self.dice.roll(4) {
                    0 => proto::Found::Dead,
                    _ => proto::Found::Alive,
                } as i32,
            })),
            5 => self.push(C::Built(proto::Built {
                node,
                build: format!("build{}", self.dice.roll(3)),
                applies: Some(proto::Applies {
                    from: 1,
                    to: match self.dice.roll(4) {
                        0 => 3,
                        _ => 4,
                    },
                }),
            })),
            8 => self.report(Reported::RoomWanted(proto::reported::RoomWanted { node })),
            9 => {
                let pool = String::from(self.dice.pick(&POOLS));
                let (from, to) = match self.dice.roll(4) {
                    0 => {
                        let from = self.dice.roll(64) << 30;
                        (from, from + (1 << 30))
                    }
                    _ => {
                        let from = self.dice.roll(PLACES) << 26;
                        (from, from + ((1 + self.dice.roll(3)) << 26))
                    }
                };
                self.report(Reported::RoomGiven(proto::reported::RoomGiven {
                    node,
                    piece: Some(proto::PoolStretch { pool, from, to }),
                }));
            }
            6 => self.push(C::NodeHeld(proto::NodeHeld {
                node,
                held: self.dice.chance().then(|| String::from("a newer change")),
            })),
            _ => self.push(C::Capacity(proto::Capacity {
                node,
                cpus: 8 + self.dice.roll(8) as u32,
                memory_total: (16 + self.dice.roll(16)) << 30,
                memory_in_use: Some(self.dice.roll(16) << 30),
                segment: 64 << 20,
                pool: POOLS
                    .iter()
                    .map(|pool| proto::PoolStretch {
                        pool: String::from(*pool),
                        from: 0,
                        to: (8 + self.dice.roll(8)) << 30,
                    })
                    .collect(),
                volumes: POOLS
                    .iter()
                    .map(|pool| proto::PoolSeen {
                        pool: String::from(*pool),
                        size: (64 + self.dice.roll(64)) << 30,
                    })
                    .collect(),
                ..Default::default()
            })),
        }
    }

    fn networks(&mut self) {
        match self.dice.roll(4) {
            0 | 1 => {
                let id = self.another(NETWORKS);
                let described = self.described();
                self.push(C::CreateNetwork(proto::CreateNetwork {
                    id: format!("n{id}"),
                    made: self.time(),
                    described,
                    range: None,
                }));
            }
            2 => {
                let network = self.some(NETWORKS);
                let described = self.described();
                self.push(C::UpdateNetwork(proto::UpdateNetwork {
                    network: format!("n{network}"),
                    described,
                }));
            }
            _ => {
                let network = self.some(NETWORKS);
                self.push(C::RemoveNetwork(proto::RemoveNetwork {
                    network: format!("n{network}"),
                }));
            }
        }
    }

    fn disks(&mut self) {
        let disk = self.some_disk();
        match self.dice.roll(6) {
            0 => self.push(C::GrowDisk(proto::GrowDisk {
                disk,
                size: (2 + self.dice.roll(8)) << 30,
            })),
            1 => {
                let described = self.described();
                self.push(C::UpdateDisk(proto::UpdateDisk { disk, described }));
            }
            2 => self.report(Reported::DiskWaiting(proto::reported::DiskWaiting {
                disk,
                why: self.dice.chance().then(|| String::from("no room")),
            })),
            3 => self.report(Reported::Failed(proto::reported::Failed {
                failed: disk,
                why: String::from("could not be made"),
            })),
            4 => {
                let i = self.disks;
                self.disks += 1;
                self.push(C::CreateDisk(proto::CreateDisk {
                    id: format!("d{i}"),
                    made: self.time(),
                    size: (1 + self.dice.roll(4)) << 30,
                    described: None,
                    live: format!("d{i}-live"),
                    base: format!("d{i}-base"),
                }));
            }
            _ => self.report(Reported::Ready(proto::ReadyDisk {
                disk,
                size: self.dice.roll(4) << 30,
                says: None,
            })),
        }
    }

    fn machines(&mut self) {
        let machine = self.some_machine();
        let on = String::from(self.worker());
        match self.dice.roll(16) {
            0 => self.push(C::StartMachine(proto::StartMachine { machine, on })),
            1 => self.push(C::PauseMachine(proto::PauseMachine { machine })),
            2 => self.push(C::ResumeMachine(proto::ResumeMachine { machine })),
            3 => self.push(C::WakeMachine(proto::WakeMachine { machine, on })),
            4 => self.push(C::ResizeMachine(proto::ResizeMachine {
                machine,
                cpus: self.dice.chance().then(|| 1 + self.dice.roll(4) as u32),
                memory: self.dice.chance().then(|| (1 + self.dice.roll(4)) << 30),
            })),
            5 => {
                let name = format!("eth{}", 1 + self.dice.roll(3));
                let net = self.net(&name);
                self.push(C::PlugDevice(proto::PlugDevice {
                    machine,
                    device: Some(proto::NewDevice {
                        kind: Some(proto::new_device::Kind::Net(net)),
                    }),
                }));
            }
            6 => {
                let disk = self.some_disk();
                self.push(C::PlugDevice(proto::PlugDevice {
                    machine,
                    device: Some(proto::NewDevice {
                        kind: Some(proto::new_device::Kind::Block(model::BlockDevice {
                            name: format!("vd{}", self.dice.roll(3)),
                            disk,
                            mount_at: None,
                        })),
                    }),
                }));
            }
            7 => self.push(C::UnplugDevice(proto::UnplugDevice {
                machine,
                name: match self.dice.chance() {
                    true => format!("eth{}", self.dice.roll(4)),
                    false => format!("vd{}", self.dice.roll(3)),
                },
            })),
            8 => self.push(C::SetEgress(proto::SetEgress {
                machine,
                net: String::from("eth0"),
                egress: Some(model::Egress {
                    egress: Some(model::egress::Egress::Everything(self.dice.chance())),
                }),
            })),
            9 => {
                let mut env = std::collections::HashMap::new();
                for _ in 0..self.dice.roll(4) {
                    env.insert(
                        format!("E{}", self.dice.roll(5)),
                        model::EnvValue {
                            env_value: Some(model::env_value::EnvValue::Value(format!(
                                "x{}",
                                self.dice.roll(9)
                            ))),
                        },
                    );
                }
                self.push(C::SetEnvironment(proto::SetEnvironment {
                    machine,
                    environment: Some(model::Environment {
                        env,
                        ..Default::default()
                    }),
                }));
            }
            10 => {
                let described = self.described();
                self.push(C::UpdateMachine(proto::UpdateMachine {
                    machine,
                    described,
                }));
            }
            11 => self.report(Reported::Waiting(proto::reported::Waiting {
                machine,
                why: self
                    .dice
                    .chance()
                    .then(|| String::from("no worker has room")),
            })),
            12 => self.report(Reported::Ended(proto::Ended {
                machine,
                how: Some(match self.dice.chance() {
                    true => proto::ended::How::Code(self.dice.roll(3) as i32),
                    false => proto::ended::How::Signal(String::from("SIGKILL")),
                }),
            })),
            13 => self.transition(&machine, model::Phase::Paused, &on),
            14 => {
                let phase = match self.dice.roll(3) {
                    0 => model::Phase::Stopped,
                    1 => model::Phase::Hibernated,
                    _ => model::Phase::Running,
                };
                self.transition(&machine, phase, &on);
            }
            _ => self.running(),
        }
    }

    /// A point a capture was asked for, now and then one never asked for.
    fn captured_point(&mut self) -> String {
        match (self.captured.is_empty(), self.dice.roll(4)) {
            (false, 0..=2) => {
                let at = self.dice.roll(self.captured.len() as u64) as usize;
                self.captured[at].0.clone()
            }
            _ => self.some_point(),
        }
    }

    fn points(&mut self) {
        if !self.captured.is_empty() && self.dice.chance() {
            let at = self.dice.roll(self.captured.len() as u64) as usize;
            let (point, on) = self.captured[at].clone();
            let layer = state_layer(&point);
            let written = self.grant(layer.clone(), &on);
            self.told(&on, Reported::Kept(point), layer, &written);
            return;
        }
        let point = self.captured_point();
        let described = self.described();
        self.push(C::UpdatePoint(proto::UpdatePoint { point, described }));
    }

    fn memory(&mut self) {
        let machine = self.some_machine();
        let layer = format!("{machine}-mem{}", self.dice.roll(3));
        let on = String::from(self.worker());
        match self.dice.chance() {
            true => self.report(Reported::Here(proto::reported::Here { here: layer, on })),
            false => self.report(Reported::Gone(proto::reported::Gone { gone: layer, on })),
        }
    }

    fn secret(&mut self) -> model::SecretRef {
        let store = self.some(STORES);
        model::SecretRef {
            store: format!("s{store}"),
            name: format!("SECRET{}", self.dice.roll(4)),
        }
    }

    fn stores(&mut self) {
        match self.dice.roll(6) {
            0 => {
                let id = self.another(STORES);
                let described = self.described();
                self.push(C::CreateStore(proto::CreateStore {
                    id: format!("s{id}"),
                    made: self.time(),
                    sealed: (0..self.dice.roll(3))
                        .map(|at| (format!("SECRET{at}"), vec![at as u8; 12]))
                        .collect(),
                    described,
                }));
            }
            1 | 2 => {
                let secret = Some(self.secret());
                self.push(C::SetSecret(proto::SetSecret {
                    secret,
                    sealed: vec![self.dice.roll(255) as u8; 12],
                    made: self.time(),
                }));
            }
            3 => {
                let secret = Some(self.secret());
                self.push(C::RemoveSecret(proto::RemoveSecret { secret }));
            }
            4 => {
                let store = self.some(STORES);
                let described = self.described();
                self.push(C::UpdateStore(proto::UpdateStore {
                    store: format!("s{store}"),
                    described,
                }));
            }
            _ => {
                let store = self.some(STORES);
                self.push(C::RemoveStore(proto::RemoveStore {
                    store: format!("s{store}"),
                }));
            }
        }
    }

    fn keys(&mut self) {
        let person = format!("person{}", self.some(PEOPLE));
        match self.dice.roll(4) {
            0 | 1 => {
                let id = self.another(KEYS);
                let described = self.described();
                self.push(C::CreateKey(proto::CreateKey {
                    id: format!("k{id}"),
                    of: person,
                    made: self.time(),
                    expires: self.later(86_400),
                    described,
                    hash: vec![id as u8; 32],
                }));
            }
            2 => {
                let key = self.some(KEYS);
                let described = self.described();
                self.push(C::UpdateKey(proto::UpdateKey {
                    key: format!("k{key}"),
                    of: person,
                    described,
                }));
            }
            _ => {
                let key = self.some(KEYS);
                self.push(C::RevokeKey(proto::RevokeKey {
                    key: format!("k{key}"),
                    of: person,
                }));
            }
        }
    }

    fn person(&mut self) -> proto::Person {
        let id = self.some(PEOPLE);
        proto::Person {
            id: format!("person{id}"),
            email: format!("person{id}@example.com"),
            name: None,
        }
    }

    fn session(&mut self) -> proto::StartSession {
        let person = Some(self.person());
        proto::StartSession {
            person,
            hash: vec![self.dice.roll(8) as u8; 32],
            until: self.later(3_600),
        }
    }

    fn people(&mut self) {
        match self.dice.roll(8) {
            0 => {
                self.another(PEOPLE);
                let session = self.session();
                self.push(C::StartSession(session));
            }
            1 => {
                let session = self.session();
                self.push(C::StartSession(session));
            }
            2 => {
                let person = self.person();
                self.push(C::SignOut(proto::SignOut {
                    person: person.id,
                    hash: vec![self.dice.roll(8) as u8; 32],
                }));
            }
            3 => {
                let attempt = self.dice.roll(6);
                self.push(C::BeginSignIn(proto::BeginSignIn {
                    attempt: Some(proto::SignInAttempt {
                        id: format!("attempt{attempt}"),
                        nonce: format!("nonce{attempt}"),
                        until: self.later(30 * 86_400),
                    }),
                    made: self.time(),
                }));
            }
            4 => self.push(C::TakeSignIn(proto::TakeSignIn {
                attempt: format!("attempt{}", self.dice.roll(6)),
                made: self.time(),
            })),
            5 => {
                let pairing = self.dice.roll(6);
                self.push(C::Pair(proto::Pair {
                    pairing: Some(proto::WaitingPairing {
                        id: format!("pairing{pairing}"),
                        code: format!("CODE{pairing}"),
                        what: None,
                        since: self.time(),
                        until: self.later(30 * 86_400),
                        approved: None,
                    }),
                    made: self.time(),
                }));
            }
            6 => {
                let session = Some(self.session());
                self.push(C::ApprovePairing(proto::ApprovePairing {
                    code: format!("CODE{}", self.dice.roll(6)),
                    session,
                    token: vec![7; 16],
                    made: self.time(),
                }));
            }
            _ => self.push(C::TakePairing(proto::TakePairing {
                pairing: format!("pairing{}", self.dice.roll(6)),
                made: self.time(),
            })),
        }
    }

    fn ports(&mut self) {
        match self.dice.roll(3) {
            0 | 1 => {
                let id = self.another(PORTS);
                let machine = self.some_machine();
                let described = self.described();
                self.push(C::AllocatePort(proto::AllocatePort {
                    id: format!("port{id}"),
                    made: self.time(),
                    ask: Some(self.allocation()),
                    to: Some(proto::Target {
                        machine,
                        net: String::from("eth0"),
                        port: 8000 + self.dice.roll(3) as u32,
                    }),
                    from: None,
                    described,
                }));
            }
            _ => {
                let port = self.some(PORTS);
                self.push(C::ReleasePort(proto::ReleasePort {
                    port: format!("port{port}"),
                }));
            }
        }
    }

    fn gateways(&mut self) {
        match self.dice.roll(3) {
            0 | 1 => {
                let id = self.another(GATEWAYS);
                let machine = self.some_machine();
                let described = self.described();
                self.push(C::CreateGateway(proto::CreateGateway {
                    id: format!("gw{id}"),
                    made: self.time(),
                    ask: Some(self.allocation()),
                    to: Some(machine),
                    from: None,
                    keys: Vec::new(),
                    host_key: Some(proto::gateway::HostKey {
                        key: format!("ssh-ed25519 KEY{id}"),
                        fingerprint: format!("SHA256:{id}"),
                    }),
                    sealed_host_key: vec![id as u8; 16],
                    described,
                }));
            }
            _ => {
                let gateway = self.some(GATEWAYS);
                self.push(C::RemoveGateway(proto::RemoveGateway {
                    gateway: format!("gw{gateway}"),
                }));
            }
        }
    }

    fn hosts(&mut self) {
        match self.dice.roll(3) {
            0 | 1 => {
                let id = self.another(HOSTS);
                let machine = self.some_machine();
                let zone = self.some(ZONES);
                let described = self.described();
                let mode = self.dice.roll(3);
                let certificate = (mode != 2).then(|| proto::HostCertificate {
                    choice: Some(proto::host_certificate::Choice::Issued(proto::IssuedFor {
                        id: format!("cert{id}"),
                        made: self.time(),
                        issuer: Some(self.issuer()),
                    })),
                });
                self.push(C::CreateHost(proto::CreateHost {
                    id: format!("host{id}"),
                    made: self.time(),
                    hostname: match self.dice.roll(4) {
                        0 => format!("w{id}.h3.zone2.example"),
                        _ => format!("h{id}.zone{zone}.example"),
                    },
                    mode: mode as i32,
                    to: Some(proto::HostTarget {
                        machine,
                        port: 8080,
                    }),
                    certificate,
                    from: None,
                    proxy_protocol: None,
                    described,
                    wakes: None,
                }));
            }
            _ => {
                let host = self.some(HOSTS);
                self.push(C::RemoveHost(proto::RemoveHost {
                    host: format!("host{host}"),
                }));
            }
        }
    }

    fn zones(&mut self) {
        match self.dice.roll(5) {
            0 => {
                let id = self.another(ZONES);
                let described = self.described();
                self.push(C::CreateZone(proto::CreateZone {
                    id: format!("zone{id}"),
                    made: self.time(),
                    domain: format!("zone{id}.example"),
                    name_servers: Vec::new(),
                    described,
                }));
            }
            1 | 2 => {
                let zone = self.some(ZONES);
                self.push(C::SetRecord(proto::SetRecord {
                    zone: format!("zone{zone}"),
                    name: format!("r{}.zone{zone}.example", self.dice.roll(5)),
                    kind: proto::RecordKind::A as i32,
                    values: vec![format!("192.0.2.{}", 1 + self.dice.roll(200))],
                    ttl: 300,
                }));
            }
            3 => {
                let zone = self.some(ZONES);
                self.push(C::UnsetRecord(proto::UnsetRecord {
                    zone: format!("zone{zone}"),
                    name: format!("r{}.zone{zone}.example", self.dice.roll(5)),
                    kind: proto::RecordKind::A as i32,
                }));
            }
            _ => {
                let zone = self.some(ZONES);
                self.push(C::RemoveZone(proto::RemoveZone {
                    zone: format!("zone{zone}"),
                }));
            }
        }
    }

    fn credentials(&mut self) {
        match self.dice.roll(3) {
            0 | 1 => {
                let id = self.another(CREDENTIALS);
                self.push(C::CreateCredential(proto::CreateCredential {
                    credential: Some(model::RegistryCredential {
                        id: format!("cred{id}"),
                        registry: format!("registry{}.example", self.dice.roll(3)),
                        username: format!("user{id}"),
                        secret: None,
                        name: format!("cred{id}"),
                        labels: std::collections::HashMap::new(),
                        tags: Vec::new(),
                        made: self.time(),
                    }),
                    sealed: vec![id as u8; 12],
                }));
            }
            _ => {
                let credential = self.some(CREDENTIALS);
                self.push(C::RemoveCredential(proto::RemoveCredential {
                    credential: format!("cred{credential}"),
                }));
            }
        }
    }

    fn own_names(&mut self) {
        let names = (0..self.dice.roll(3))
            .map(|at| {
                let which = self.dice.roll(2);
                proto::set_own_names::Named {
                    name: Some(proto::OwnName {
                        hostname: format!("own{at}-{which}.example"),
                        certificate: format!("owncert{at}-{which}"),
                        ..Default::default()
                    }),
                    issuer: Some(self.issuer()),
                }
            })
            .collect();
        self.push(C::SetOwnNames(proto::SetOwnNames {
            names,
            made: self.time(),
        }));
    }

    fn addresses(&mut self) {
        let node = String::from(match self.dice.roll(4) {
            0 => "i1",
            _ => self.worker(),
        });
        let held = (0..self.dice.roll(3))
            .map(|_| proto::RangeHeld {
                range: String::from(self.dice.pick(&["web", "web2", "edge"])),
                address: format!("198.51.100.{}", 1 + self.dice.roll(10)),
                ..Default::default()
            })
            .collect();
        let dns = self.dice.chance().then(|| proto::Dns {
            address: format!("198.51.100.{}", 50 + self.dice.roll(4)),
            name: format!("ns{}.example", self.dice.roll(4)),
        });
        self.push(C::HoldAddresses(proto::HoldAddresses { node, held, dns }));
    }

    /// The issuer's account, and proofs of the names of the certificates
    /// hosts asked for.
    fn acme(&mut self) {
        match self.dice.roll(3) {
            0 => self.push(C::AcmeAccount(proto::AcmeAccount {
                issuer: format!("issuer{}", self.dice.roll(3)),
                directory: String::from("https://acme.example/directory"),
                credentials: vec![1 + self.dice.roll(200) as u8; 16],
            })),
            _ => {
                let host = self.some(HOSTS);
                let token = self.dice.roll(1 << 20);
                self.push(C::Prove(proto::Prove {
                    certificate: format!("cert{host}"),
                    dns: Vec::new(),
                    http: vec![proto::Http01 {
                        token: format!("token{token}"),
                        answer: format!("answer{token}"),
                        hostname: format!("h{host}.zone{}.example", self.dice.roll(3)),
                        certificate: format!("cert{host}"),
                    }],
                }));
            }
        }
    }

    /// Machines that wait for room together, and a stop that frees room for
    /// exactly one of them: two machines run on w1 and stop, so that w1 holds
    /// their disks; a larger one fills w1; both are asked to start again, and
    /// wait for w1, which holds their disks; the larger one stops.
    fn waiting_for_room(&mut self) {
        for worker in WORKERS {
            self.push(C::Capacity(proto::Capacity {
                node: String::from(worker),
                cpus: 64,
                memory_total: 512 << 30,
                memory_in_use: Some(0),
                overcommit: Some(proto::Overcommit {
                    most: Some(proto::overcommit::Most::Times(1.0)),
                }),
                segment: 64 << 20,
                ..Default::default()
            }));
        }
        let mut made = Vec::new();
        for memory in [300u64, 300, 400] {
            let i = self.disks;
            self.disks += 1;
            let m = self.machines;
            self.machines += 1;
            let machine = format!("m{m}");
            self.push(C::CreateDisk(proto::CreateDisk {
                id: format!("d{i}"),
                made: self.time(),
                size: 1 << 30,
                described: None,
                live: format!("d{i}-live"),
                base: format!("d{i}-base"),
            }));
            self.report(Reported::Ready(proto::ReadyDisk {
                disk: format!("d{i}"),
                size: 0,
                says: None,
            }));
            self.push(C::CreateMachine(proto::CreateMachine {
                id: machine.clone(),
                made: self.time(),
                start: Some(model::Start {
                    from: Some(model::start::From::Efi(model::FromEfi {
                        disk: format!("d{i}"),
                        size: Some(model::Size {
                            cpus: 1,
                            memory: memory << 30,
                            most: None,
                        }),
                    })),
                }),
                described: None,
                devices: Vec::new(),
                on: String::from("w1"),
            }));
            self.transition(&machine, model::Phase::Running, "w1");
            if memory == 300 {
                self.push(C::StopMachine(proto::StopMachine {
                    machine: machine.clone(),
                    force: true,
                    grace: 0,
                }));
                self.transition(&machine, model::Phase::Stopped, "w1");
            }
            made.push(machine);
        }
        for machine in &made[..2] {
            self.push(C::StartMachine(proto::StartMachine {
                machine: machine.clone(),
                on: String::new(),
            }));
        }
        self.push(C::StopMachine(proto::StopMachine {
            machine: made[2].clone(),
            force: true,
            grace: 0,
        }));
        self.transition(&made[2], model::Phase::Stopped, "w1");
    }

    /// A gateway given an address from the range for ports: on the seeded
    /// states every such address is held by two nodes, so the node it is
    /// held by is the first holder the cluster finds.
    fn gateway_on_held_addresses(&mut self) {
        let id = self.another(GATEWAYS);
        self.push(C::CreateGateway(proto::CreateGateway {
            id: format!("gw{id}"),
            made: self.time(),
            ask: Some(proto::Allocation {
                seed: 7,
                ..self.allocation()
            }),
            to: None,
            from: None,
            keys: Vec::new(),
            host_key: Some(proto::gateway::HostKey {
                key: format!("ssh-ed25519 KEY{id}"),
                fingerprint: format!("SHA256:{id}"),
            }),
            sealed_host_key: vec![id as u8; 16],
            described: None,
        }));
    }

    /// A worker gives back room in which the only places listed are free:
    /// it is granted a place, gives it back, and then gives back the piece of
    /// room around it, which the cluster takes since nothing there is used.
    fn room_over_free_places(&mut self) {
        let place = proto::Segment {
            on: String::from("storage-1"),
            at: 30 << 26,
            r#use: None,
        };
        let layer = memory_layer("room-mem");
        self.grant_these(layer.clone(), "w1", vec![place.clone()]);
        self.report(Reported::GivenBack(proto::reported::GivenBack {
            layer: Some(layer),
            segments: vec![Log::at(&place)],
            node: String::from("w1"),
        }));
        self.report(Reported::RoomGiven(proto::reported::RoomGiven {
            node: String::from("w1"),
            piece: Some(proto::PoolStretch {
                pool: String::from("storage-1"),
                from: 30 << 26,
                to: 31 << 26,
            }),
        }));
    }

    /// A worker that joins, is granted places for a layer of memory and a
    /// layer of a point's state that nothing refers to, and drains and
    /// leaves holding them: only its leaving frees them.
    fn leaving_with_places(&mut self) {
        let node = "w6";
        self.push(C::Join(proto::JoinNode {
            name: String::from(node),
            at: String::from("10.0.0.6"),
            kind: proto::NodeKind::Worker as i32,
            applies: Some(proto::Applies { from: 1, to: 4 }),
        }));
        self.push(C::Health(proto::FoundHealth {
            node: String::from(node),
            found: proto::Found::Alive as i32,
        }));
        for (at, layer) in [memory_layer("orphan-mem0"), state_layer("orphan-point")]
            .into_iter()
            .enumerate()
        {
            let places = (0..2)
                .map(|k| proto::Segment {
                    on: String::from(POOLS[at % 2]),
                    at: ((1 << 13) + at as u64 * 4 + k) << 26,
                    r#use: None,
                })
                .collect();
            self.grant_these(layer, node, places);
        }
        self.push(C::Drain(proto::DrainNode {
            node: String::from(node),
        }));
        self.push(C::Leave(proto::LeaveNode {
            node: String::from(node),
        }));
    }

    /// Machines asked for without a worker, several at once and large, so
    /// that the cluster picks their workers and some wait for room until
    /// others stop.
    fn burst(&mut self) {
        for _ in 0..2 + self.dice.roll(4) {
            let i = self.disks;
            self.disks += 1;
            let m = self.machines;
            self.machines += 1;
            self.push(C::CreateDisk(proto::CreateDisk {
                id: format!("d{i}"),
                made: self.time(),
                size: 1 << 30,
                described: None,
                live: format!("d{i}-live"),
                base: format!("d{i}-base"),
            }));
            self.report(Reported::Ready(proto::ReadyDisk {
                disk: format!("d{i}"),
                size: 0,
                says: None,
            }));
            self.push(C::CreateMachine(proto::CreateMachine {
                id: format!("m{m}"),
                made: self.time(),
                start: Some(model::Start {
                    from: Some(model::start::From::Efi(model::FromEfi {
                        disk: format!("d{i}"),
                        size: Some(model::Size {
                            cpus: 1,
                            memory: (64 + self.dice.roll(4) * 64) << 30,
                            most: None,
                        }),
                    })),
                }),
                described: None,
                devices: Vec::new(),
                on: String::new(),
            }));
        }
        for _ in 0..self.dice.roll(3) {
            let back = 1 + self.dice.roll(8);
            let machine = format!("m{}", self.machines.saturating_sub(back));
            self.push(C::StopMachine(proto::StopMachine {
                machine: machine.clone(),
                force: true,
                grace: 0,
            }));
            for worker in WORKERS {
                self.transition(&machine, model::Phase::Stopped, worker);
            }
        }
        for _ in 0..self.dice.roll(4) {
            let back = 1 + self.dice.roll(12);
            let machine = format!("m{}", self.machines.saturating_sub(back));
            self.push(C::StartMachine(proto::StartMachine {
                machine,
                on: String::new(),
            }));
        }
    }

    /// A worker gives back room, now and then where places are listed.
    fn room(&mut self) {
        let at = self.dice.roll(WORKERS.len() as u64);
        let node = String::from(WORKERS[at as usize]);
        let pool = String::from(self.dice.pick(&POOLS));
        let (from, to) = match self.dice.roll(3) {
            0 => {
                let from = (at << 40) + (self.dice.roll(64) << 30);
                (from, from + (1 << 30))
            }
            _ => {
                let from = self.dice.roll(PLACES) << 26;
                (from, from + ((1 + self.dice.roll(3)) << 26))
            }
        };
        self.report(Reported::RoomGiven(proto::reported::RoomGiven {
            node,
            piece: Some(proto::PoolStretch { pool, from, to }),
        }));
    }

    fn allocation(&self) -> proto::Allocation {
        proto::Allocation {
            range: Some(proto::RangeConfig {
                name: String::from("ports"),
                r#use: proto::RangeUse::Ports as i32,
                blocks: vec![String::from("203.0.113.0/28")],
                only: Vec::new(),
            }),
            protocol: 0,
            address: None,
            port: Some(model::PortOrRange {
                port_or_range: Some(model::port_or_range::PortOrRange::Port(
                    2000 + self.dice.roll(4) as u32,
                )),
            }),
            seed: self.dice.roll(1 << 20),
        }
    }

    fn issuer(&self) -> proto::IssuerChosen {
        proto::IssuerChosen {
            name: String::from("issuer"),
            proof: proto::Proof::Signed as i32,
        }
    }

    /// Nodes beyond the workers machines are placed on: they join, drain,
    /// leave and join again, between the others in the list of members.
    fn extra(&mut self) {
        let (name, kind) = match self.dice.roll(3) {
            0 => ("w4", proto::NodeKind::Worker),
            1 => ("w5", proto::NodeKind::Worker),
            _ => ("i1", proto::NodeKind::Ingress),
        };
        let node = String::from(name);
        match self.dice.roll(3) {
            0 => {
                self.push(C::Join(proto::JoinNode {
                    name: node.clone(),
                    at: format!("10.0.1.{}", 1 + self.dice.roll(9)),
                    kind: kind as i32,
                    applies: Some(proto::Applies { from: 1, to: 4 }),
                }));
                self.push(C::Health(proto::FoundHealth {
                    node,
                    found: proto::Found::Alive as i32,
                }));
            }
            1 => self.push(C::Drain(proto::DrainNode { node })),
            _ => self.push(C::Leave(proto::LeaveNode { node })),
        }
    }

    fn images(&mut self) {
        match self.dice.roll(3) {
            0 | 1 => {
                let i = self.disks;
                self.disks += 1;
                let image = self.some(IMAGES);
                if image == self.made[IMAGES] {
                    self.another(IMAGES);
                }
                let described = self.described();
                self.from_image.push((format!("d{i}"), image));
                self.push(C::DiskFromImage(proto::DiskFromImage {
                    id: format!("d{i}"),
                    made: self.time(),
                    image: format!("registry.example/image{image}:1"),
                    credentials: None,
                    described,
                    live: format!("d{i}-live"),
                    credential: String::new(),
                }));
            }
            2 if self.dice.chance() && !self.from_image.is_empty() => {
                let at = self.dice.roll(self.from_image.len() as u64) as usize;
                let (disk, image) = self.from_image[at].clone();
                self.report(Reported::Resolved(proto::reported::Resolved {
                    disk,
                    digest: format!("sha256:{image:064x}"),
                }));
            }
            _ => {
                let disk = self.some_disk();
                let image = self.some(IMAGES);
                self.report(Reported::Ready(proto::ReadyDisk {
                    disk,
                    size: 1 << 30,
                    says: Some(model::ImageSays {
                        image: format!("registry.example/image{image}:1"),
                        command: vec![String::from("/bin/sh")],
                        ..Default::default()
                    }),
                }));
            }
        }
    }

    fn raise(&mut self) {
        self.push(C::RaiseRules(proto::RaiseRules {
            to: 2 + self.dice.roll(3) as u32,
        }));
    }
}

/// The state a run of `seed` begins from, at `rules`, whole as a keep
/// writes it (the places beside the rest, at their field's number, since
/// the agreed state's Rust type may have no field for them): an empty one for
/// seeds 1 to 4 (and every seed below 10 but those), and for seeds 5 to 8 a
/// state as builds before the cluster held each place once may have left:
/// places listed twice (some with the same holder and use, some free),
/// places held by a worker that is no member, and for seeds 7 and 8 a place
/// off the grid of every worker's segments and one beyond a pebibyte.
pub fn start(rules: u32, seed: u64) -> Vec<u8> {
    if !(5..=8).contains(&seed) && seed < 10 {
        return prost::Message::encode_to_vec(&proto::State {
            rules,
            ..Default::default()
        });
    }
    let place = |on: &str, at: u64, r#use: proto::segment::Use| proto::Segment {
        on: String::from(on),
        at,
        r#use: Some(r#use),
    };
    let free = || proto::segment::Use::Free(proto::segment::Free {});
    let held = |by: &str, layer: &str| {
        proto::segment::Use::Held(proto::segment::Held {
            by: String::from(by),
            layer: Some(disk_layer(layer)),
            incarnation: 1,
            sequence: 0,
        })
    };
    let sealed = |layer: &str| {
        proto::segment::Use::Sealed(proto::segment::Sealed {
            layer: Some(disk_layer(layer)),
        })
    };
    let mut segments = vec![
        place("storage-1", 3 << 26, free()),
        place("storage-1", 3 << 26, held("w1", "d0-live")),
        place("storage-2", 5 << 26, sealed("d0-base")),
        place("storage-2", 5 << 26, free()),
        place("storage-1", 7 << 26, held("w2", "d1-live")),
        place("storage-1", 7 << 26, held("w2", "d1-live")),
        place("storage-2", 9 << 26, free()),
        place("storage-2", 9 << 26, free()),
        place("storage-1", 11 << 26, held("w9", "d2-live")),
        place("storage-2", 12 << 26, held("w9", "stray0")),
    ];
    if matches!(seed, 7 | 8) || (seed >= 10 && seed % 2 == 1) {
        segments.push(place("storage-1", (13 << 26) + 4096, held("w3", "d1-live")));
        segments.push(place("storage-2", (1 << 50) + (2 << 26), sealed("d2-base")));
    }
    let mut state = proto::State {
        rules,
        ..Default::default()
    };
    let mut beside = Beside::default();
    if matches!(seed, 6..=8) || seed >= 10 {
        beside = seeded_beside(&mut state);
    }
    let mut whole = prost::Message::encode_to_vec(&state);
    for segment in &segments {
        prost::encoding::message::encode(PLACES_FIELD, segment, &mut whole);
    }
    for making in &beside.making {
        prost::encoding::message::encode(MAKING_FIELD, making, &mut whole);
    }
    for image in &beside.images {
        prost::encoding::message::encode(IMAGES_FIELD, image, &mut whole);
    }
    whole
}

/// The agreed state's field number of its places.
const PLACES_FIELD: u32 = 16;
/// The agreed state's field number of the disks being made.
const MAKING_FIELD: u32 = 21;
/// The agreed state's field number of the images' layers.
const IMAGES_FIELD: u32 = 22;

/// What a start lists beside the rest, in the kinds the agreed state's Rust
/// type may have no field for.
#[derive(Default)]
struct Beside {
    making: Vec<proto::Making>,
    images: Vec<proto::ImageLayer>,
}

/// What a state kept by builds before the refusals that keep them out may
/// hold beside its places: two images made and named by no volume, so that
/// both get a fresh name in one pass; two zones, one inside the other; and
/// every address of a range for ports held by two nodes.
fn seeded_beside(state: &mut proto::State) -> Beside {
    let mut beside = Beside::default();
    for name in ["a", "b", "c"] {
        let digest = format!("sha256:{}", name.repeat(64));
        let layer = format!("image{name}-1");
        let disk = format!("dimage-{name}");
        beside.images.push(proto::ImageLayer {
            digest: digest.clone(),
            generation: 1,
            layer: layer.clone(),
            made: false,
            size: 0,
            says: None,
            maker: disk.clone(),
        });
        state.disks.push(model::Disk {
            id: disk.clone(),
            size: 1 << 30,
            ..Default::default()
        });
        state.volumes.push(proto::Volume {
            name: disk.clone(),
            size: 1 << 30,
            chain: vec![
                proto::ChainLayer {
                    layer,
                    is: proto::chain_layer::Is::Frozen as i32,
                },
                proto::ChainLayer {
                    layer: format!("{disk}-live"),
                    is: proto::chain_layer::Is::Live as i32,
                },
            ],
            ..Default::default()
        });
        beside.making.push(proto::Making {
            disk,
            from: Some(proto::making::From::Image(format!(
                "registry.example/image{name}:1"
            ))),
            credentials: None,
            digest,
        });
    }
    state.image_names = 3;
    for (id, domain) in [
        ("zone-outer", "zone2.example"),
        ("zone-inner", "h3.zone2.example"),
    ] {
        state.zones.push(proto::Zone {
            id: String::from(id),
            domain: String::from(domain),
            ..Default::default()
        });
    }
    for (name, by) in [("ports", "i1"), ("ports-b", "w1")] {
        state.ranges.push(proto::Range {
            name: String::from(name),
            r#use: proto::RangeUse::Ports as i32,
            blocks: vec![String::from("203.0.113.0/28")],
            held: (0..16)
                .map(|at| proto::range::Held {
                    address: format!("203.0.113.{at}"),
                    by: String::from(by),
                })
                .collect(),
            ..Default::default()
        });
    }
    beside
}

/// The kinds of change the generator cannot make, each with why: none
/// today. A kind listed here is left out of the test that every kind of
/// change is made.
#[allow(
    dead_code,
    reason = "read by same_state alone of the generator's users"
)]
pub const NOT_MADE: &[(&str, &str)] = &[];

/// The kinds of change no state can refuse, each with why. Every other kind
/// is refused at least once over the fixtures' runs.
#[allow(
    dead_code,
    reason = "read by same_state alone of the generator's users"
)]
pub const NEVER_REFUSED: &[(&str, &str)] = &[
    (
        "LeaderElected",
        "a leader's election is noted whatever the state",
    ),
    (
        "Reported::RoomWanted",
        "a worker asking for room is answered from the free places, or with none",
    ),
    (
        "Reported::Local",
        "a worker's own list of what it keeps is taken as it is",
    ),
    (
        "Reported::GivenBack",
        "places given back that are not the worker's are passed over",
    ),
    (
        "Reported::Dropped",
        "volumes a worker let go that it never had are passed over",
    ),
    (
        "SignOut",
        "signing out a session that is not there is noted as done",
    ),
    (
        "ReportedMany",
        "each report's refusal is part of the answer, never the change's",
    ),
    (
        "Reported::Here",
        "a layer of memory a worker has is noted, known or not",
    ),
    (
        "Reported::Gone",
        "a layer of memory a worker no longer has is noted, known or not",
    ),
    (
        "Reported::Unreadable",
        "a layer that is no image's is passed over, and an image's is made anew",
    ),
];

/// How many times the coverage that ends every log goes round its kinds of
/// change.
const ROUNDS: u64 = 3;

/// How many names an image can have been given before the one an
/// unreadable layer names: its name has the count of every image's name the
/// cluster made, which the logs keep below this.
const UNREADABLE_WINDOW: u64 = 24;

impl Log {
    /// Every kind of change the steps before never make, or never make go
    /// through or be refused, made after them: each in a state where it goes
    /// through and in one where it is refused, on things made for it, which
    /// are written, changed in place and taken out. It comes after the steps,
    /// so that what the steps make is the same as before it was added.
    fn coverage(&mut self) {
        for round in 0..ROUNDS {
            self.covered_nodes(round);
            self.covered_reports(round);
            self.covered_disks(round);
            let (machine, on) = self.covered_machine(round);
            self.covered_machine_changes(round, &machine, &on);
            self.covered_secrets(round);
            self.covered_ports(round, &machine);
            self.covered_gateways(round, &machine);
            self.covered_zones_and_hosts(round, &machine, &on);
            self.covered_credentials(round);
            self.covered_certificates(round);
            self.covered_pairing(round);
            self.covered_many(round);
        }
    }

    fn covered_nodes(&mut self, round: u64) {
        let node = |name: &str| String::from(name);
        self.push(C::LeaderElected(proto::LeaderElected {
            node: format!("ctl-{round}"),
        }));
        self.push(C::Join(proto::JoinNode {
            name: String::new(),
            at: String::from("10.0.9.1"),
            kind: proto::NodeKind::Worker as i32,
            applies: None,
        }));
        self.push(C::Join(proto::JoinNode {
            name: node("w9"),
            at: String::from("10.0.9.9"),
            kind: proto::NodeKind::Worker as i32,
            applies: Some(proto::Applies { from: 9, to: 9 }),
        }));
        self.push(C::Join(proto::JoinNode {
            name: node("i9"),
            at: String::from("10.0.9.19"),
            kind: proto::NodeKind::Ingress as i32,
            applies: Some(proto::Applies { from: 1, to: 4 }),
        }));
        for name in ["nobody", "i9"] {
            self.push(C::Exclude(proto::ExcludeNode { node: node(name) }));
            self.push(C::Include(proto::IncludeNode { node: node(name) }));
            self.push(C::Undrain(proto::UndrainNode { node: node(name) }));
            self.push(C::Capacity(proto::Capacity {
                node: node(name),
                cpus: 4,
                memory_total: 8 << 30,
                ..Default::default()
            }));
        }
        self.push(C::Health(proto::FoundHealth {
            node: node("nobody"),
            found: proto::Found::Alive as i32,
        }));
        self.push(C::Built(proto::Built {
            node: String::new(),
            build: String::from("build0"),
            applies: None,
        }));
        self.push(C::HoldAddresses(proto::HoldAddresses {
            node: String::new(),
            held: Vec::new(),
            dns: None,
        }));
        self.push(C::HoldAddresses(proto::HoldAddresses {
            node: node("i9"),
            held: vec![proto::RangeHeld {
                range: String::from("web"),
                address: format!("198.51.100.{}", 20 + round),
                ..Default::default()
            }],
            dns: Some(proto::Dns {
                address: format!("198.51.100.{}", 60 + round),
                name: format!("ns{round}.zone0.example"),
            }),
        }));
        let worker = String::from(self.worker());
        for held in [Some(String::from("a newer change")), None] {
            self.push(C::NodeHeld(proto::NodeHeld {
                node: worker.clone(),
                held,
            }));
        }
        self.push(C::NodeHeld(proto::NodeHeld {
            node: node("nobody"),
            held: None,
        }));
        self.push(C::Drain(proto::DrainNode { node: node("w9") }));
        self.push(C::Leave(proto::LeaveNode { node: node("w9") }));
        self.push(C::Join(proto::JoinNode {
            name: node("w8"),
            at: String::from("10.0.9.8"),
            kind: proto::NodeKind::Worker as i32,
            applies: Some(proto::Applies { from: 1, to: 4 }),
        }));
        self.push(C::Capacity(proto::Capacity {
            node: node("w8"),
            cpus: 4,
            memory_total: 8 << 30,
            segment: 64 << 20,
            pool: vec![proto::PoolStretch {
                pool: String::from(POOLS[0]),
                from: 7 << 40,
                to: (7 << 40) + (1 << 30),
            }],
            volumes: vec![proto::PoolSeen {
                pool: String::from(POOLS[0]),
                size: (4 << 40) + ((1 + round) << 30),
            }],
            ..Default::default()
        }));
        self.push(C::Drain(proto::DrainNode { node: node("w8") }));
        self.push(C::Leave(proto::LeaveNode { node: node("w8") }));
        for (build, applies) in [
            (
                format!("ctl-build{round}"),
                Some(proto::Applies { from: 1, to: 4 }),
            ),
            (
                format!("ctl-build{round}"),
                Some(proto::Applies { from: 1, to: 3 }),
            ),
            (format!("ctl-other{round}"), None),
        ] {
            self.push(C::Built(proto::Built {
                node: format!("ctl-{}", round % 2),
                build,
                applies,
            }));
        }
        self.push(C::Leave(proto::LeaveNode { node: node("i9") }));
    }

    fn covered_reports(&mut self, round: u64) {
        let worker = String::from(self.worker());
        self.report(Reported::Here(proto::reported::Here {
            here: String::from("m0-mem0"),
            on: String::new(),
        }));
        self.report(Reported::Gone(proto::reported::Gone {
            gone: String::from("m0-mem0"),
            on: String::new(),
        }));
        self.report(Reported::Unreadable(proto::reported::Unreadable {
            layer: format!("stray{round}"),
            why: String::from("its blocks do not read"),
        }));
        self.report(Reported::Unreadable(proto::reported::Unreadable {
            layer: String::new(),
            why: String::new(),
        }));
        let from_image = self.disks;
        self.disks += 1;
        let disk = format!("d{from_image}");
        self.push(C::DiskFromImage(proto::DiskFromImage {
            id: disk.clone(),
            made: self.time(),
            image: format!("registry.example/covered{round}:1"),
            credentials: None,
            described: None,
            live: format!("{disk}-live"),
            credential: String::new(),
        }));
        let stem = format!("c0ffee{round:018x}");
        self.report(Reported::Resolved(proto::reported::Resolved {
            disk,
            digest: format!("sha256:{stem}{:040x}", 0),
        }));
        for minted in 1..=UNREADABLE_WINDOW {
            self.report(Reported::Unreadable(proto::reported::Unreadable {
                layer: format!("image-{stem}-n{minted}"),
                why: String::from("its blocks do not read"),
            }));
        }
        self.report(Reported::RoomWanted(proto::reported::RoomWanted {
            node: worker.clone(),
        }));
        self.report(Reported::Dropped(proto::reported::Dropped {
            node: worker,
            volumes: vec![format!("cdisk{round}")],
        }));
        let empty = self.disks;
        self.disks += 1;
        let disk = format!("d{empty}");
        self.push(C::CreateDisk(proto::CreateDisk {
            id: disk.clone(),
            made: None,
            size: 1 << 30,
            described: None,
            live: format!("{disk}-live"),
            base: format!("{disk}-base"),
        }));
        self.report(Reported::Empty(format!("{disk}-live")));
        self.report(Reported::Frozen(proto::reported::Frozen {
            frozen: disk.clone(),
            live: format!("{disk}-live2"),
        }));
        self.report(Reported::Empty(format!("{disk}-live")));
        self.report(Reported::Empty(String::new()));
    }

    fn covered_disks(&mut self, round: u64) {
        let at = self.disks;
        self.disks += 1;
        let disk = format!("d{at}");
        for url in ["https://images.example/disk.img", ""] {
            let described = self.described();
            self.push(C::DiskFromUrl(proto::DiskFromUrl {
                id: disk.clone(),
                made: self.time(),
                url: String::from(url),
                described,
                live: format!("{disk}-live"),
                base: format!("{disk}-base"),
            }));
        }
        self.push(C::CreateDisk(proto::CreateDisk {
            id: disk.clone(),
            made: None,
            size: 1 << 30,
            described: None,
            live: format!("{disk}-live{round}"),
            base: format!("{disk}-base{round}"),
        }));
        self.push(C::DiskFromImage(proto::DiskFromImage {
            id: disk.clone(),
            made: self.time(),
            image: String::from("registry.example/image0:1"),
            credentials: None,
            described: None,
            live: format!("{disk}-live{round}"),
            credential: String::new(),
        }));
        self.push(C::CreateStore(proto::CreateStore {
            id: disk.clone(),
            made: self.time(),
            sealed: std::collections::HashMap::new(),
            described: None,
        }));
        self.push(C::CreateKey(proto::CreateKey {
            id: disk,
            of: String::from("person0"),
            made: self.time(),
            expires: self.later(86_400),
            described: None,
            hash: vec![round as u8; 32],
        }));
    }

    /// A disk and a machine that runs from it, from an image, on a worker
    /// the dice pick: its name and the worker.
    fn covered_machine(&mut self, round: u64) -> (String, String) {
        let i = self.disks;
        self.disks += 1;
        let m = self.machines;
        self.machines += 1;
        let disk = format!("d{i}");
        let machine = format!("m{m}");
        let on = String::from(self.worker());
        self.push(C::Health(proto::FoundHealth {
            node: on.clone(),
            found: proto::Found::Alive as i32,
        }));
        self.push(C::Undrain(proto::UndrainNode { node: on.clone() }));
        self.push(C::Include(proto::IncludeNode { node: on.clone() }));
        self.push(C::NodeHeld(proto::NodeHeld {
            node: on.clone(),
            held: None,
        }));
        self.push(C::Capacity(proto::Capacity {
            node: on.clone(),
            cpus: 1_024,
            memory_total: 1 << 50,
            memory_in_use: Some(0),
            ..Default::default()
        }));
        self.push(C::CreateDisk(proto::CreateDisk {
            id: disk.clone(),
            made: None,
            size: 1 << 30,
            described: None,
            live: format!("{disk}-live"),
            base: format!("{disk}-base"),
        }));
        let base = self.own_places(i, 8, 1);
        self.grant_these(disk_layer(&format!("{disk}-base")), &on, base.clone());
        self.stamped(
            &on,
            Reported::Whole(disk_layer(&format!("{disk}-base"))),
            Some(proto::Places {
                places: base.iter().map(Log::at).collect(),
            }),
        );
        self.report(Reported::Ready(proto::ReadyDisk {
            disk: disk.clone(),
            size: 0,
            says: None,
        }));
        self.push(C::CreateMachine(proto::CreateMachine {
            id: machine.clone(),
            made: None,
            start: Some(model::Start {
                from: Some(model::start::From::Oci(Box::new(model::FromOci {
                    disk: disk.clone(),
                    size: Some(model::Size {
                        cpus: 1,
                        memory: 1 << 30,
                        most: Some(model::MostGiven {
                            cpus: Some(2),
                            memory: Some(2 << 30),
                        }),
                    }),
                    inside: Some(model::Inside {
                        run: Some(model::Run {
                            command: vec![String::from("/bin/sh")],
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                }))),
            }),
            described: None,
            devices: vec![proto::NewDevice {
                kind: Some(proto::new_device::Kind::Net(proto::NewNet {
                    name: String::from("eth0"),
                    network: String::from("n1"),
                    address: format!("10.3.{round}.{}", 2 + m % 200),
                    ..Default::default()
                })),
            }],
            on: on.clone(),
        }));
        self.transition(&machine, model::Phase::Running, &on);
        self.running.push((machine.clone(), disk, on.clone()));
        (machine, on)
    }

    fn covered_machine_changes(&mut self, round: u64, machine: &str, on: &str) {
        let m = || String::from(machine);
        self.push(C::SetNames(proto::SetNames {
            machine: m(),
            net: String::from("eth0"),
            names: vec![format!("web{round}"), format!("www{round}")],
        }));
        self.push(C::SetNames(proto::SetNames {
            machine: m(),
            net: String::from("eth9"),
            names: vec![String::from("nowhere")],
        }));
        for target in [m(), String::from("nobody")] {
            self.push(C::SetServices(proto::SetServices {
                machine: target,
                services: vec![model::UsesService {
                    service: format!("service{round}"),
                    config: None,
                }],
            }));
        }
        self.push(C::ResizeMachine(proto::ResizeMachine {
            machine: m(),
            cpus: Some(2),
            memory: Some(2 << 30),
        }));
        self.push(C::ResizeMachine(proto::ResizeMachine {
            machine: m(),
            cpus: Some(9),
            memory: None,
        }));
        self.push(C::PauseMachine(proto::PauseMachine { machine: m() }));
        self.transition(machine, model::Phase::Paused, on);
        self.push(C::ResumeMachine(proto::ResumeMachine { machine: m() }));
        self.transition(machine, model::Phase::Running, on);
        let block = self.disks;
        self.disks += 1;
        let disk = format!("d{block}");
        self.push(C::CreateDisk(proto::CreateDisk {
            id: disk.clone(),
            made: None,
            size: 1 << 30,
            described: None,
            live: format!("{disk}-live"),
            base: format!("{disk}-base"),
        }));
        self.report(Reported::Ready(proto::ReadyDisk {
            disk: disk.clone(),
            size: 0,
            says: None,
        }));
        self.push(C::PlugDevice(proto::PlugDevice {
            machine: m(),
            device: Some(proto::NewDevice {
                kind: Some(proto::new_device::Kind::Block(model::BlockDevice {
                    name: String::from("data"),
                    disk,
                    mount_at: None,
                })),
            }),
        }));
        for name in ["data", "boot", "nothing"] {
            self.push(C::UnplugDevice(proto::UnplugDevice {
                machine: m(),
                name: String::from(name),
            }));
        }
        self.push(C::HibernateMachine(proto::HibernateMachine {
            machine: m(),
        }));
        let hidden = format!("{machine}.h{round}");
        self.report(Reported::Taken(proto::TakenHere {
            point: hidden.clone(),
            of: Some(proto::Taken {
                memory: vec![proto::MemoryRegion {
                    at: 0,
                    size: 1 << 30,
                    layers: vec![format!("{machine}-mem{round}")],
                }],
                disks: Vec::new(),
            }),
            machine: m(),
        }));
        let disk = self
            .running
            .iter()
            .rev()
            .find(|(name, _, _)| name == machine)
            .and_then(|(_, disk, _)| disk.strip_prefix('d')?.parse().ok())
            .unwrap_or(0);
        let written = self.own_places(disk, 12, 1);
        self.grant_these(state_layer(&hidden), on, written.clone());
        self.stamped(
            on,
            Reported::Kept(hidden),
            Some(proto::Places {
                places: written.iter().map(Log::at).collect(),
            }),
        );
        self.transition(machine, model::Phase::Hibernated, on);
        let point = format!("cpoint{round}x{}", self.machines);
        let boot = self
            .running
            .iter()
            .rev()
            .find(|(name, _, _)| name == machine)
            .map(|(_, disk, _)| disk.clone())
            .unwrap_or_default();
        self.report(Reported::Dropped(proto::reported::Dropped {
            node: String::from(on),
            volumes: vec![boot],
        }));
        self.push(C::CaptureMachine(proto::CaptureMachine {
            machine: m(),
            point: point.clone(),
            disks: vec![proto::CapturedDisk {
                name: String::from("boot"),
                disk: format!("{point}-boot"),
                live: format!("{point}-live"),
            }],
            ..Default::default()
        }));
        self.captured.push((point.clone(), String::from(on)));
        self.push(C::RemovePoint(proto::RemovePoint { point }));
        self.push(C::WakeMachine(proto::WakeMachine {
            machine: m(),
            on: String::new(),
        }));
        self.transition(machine, model::Phase::Running, on);
        self.push(C::WakeMachine(proto::WakeMachine {
            machine: m(),
            on: String::new(),
        }));
        let to = WORKERS
            .iter()
            .find(|worker| **worker != on)
            .copied()
            .unwrap_or(WORKERS[0]);
        for times in 0..2 {
            self.push(C::MoveMachine(proto::MoveMachine {
                machine: m(),
                to: String::from(to),
                held_still_at_most: None,
            }));
            self.report(Reported::Stayed(proto::reported::Stayed {
                machine: m(),
                why: format!("the destination refused, {times}"),
                doing: proto::Doing::Move as i32,
                at: self.time(),
                ..Default::default()
            }));
        }
    }

    fn covered_secrets(&mut self, round: u64) {
        let id = self.another(STORES);
        let store = format!("s{id}");
        self.push(C::CreateStore(proto::CreateStore {
            id: store.clone(),
            made: self.time(),
            sealed: [(String::from("CERT"), vec![1; 12])].into_iter().collect(),
            described: None,
        }));
        for target in [store.clone(), String::from("nostore")] {
            self.push(C::SetAllSecrets(proto::SetAllSecrets {
                store: target,
                sealed: [
                    (String::from("CERT"), vec![2 + round as u8; 12]),
                    (String::from("KEY"), vec![3; 12]),
                ]
                .into_iter()
                .collect(),
                made: self.time(),
            }));
        }
    }

    fn covered_ports(&mut self, round: u64, machine: &str) {
        let target = |net: &str| proto::Target {
            machine: String::from(machine),
            net: String::from(net),
            port: 8080 + round as u32,
        };
        let mut ports = Vec::new();
        for _ in 0..2 {
            let id = self.another(PORTS);
            let port = format!("port{id}");
            self.push(C::AllocatePort(proto::AllocatePort {
                id: port.clone(),
                made: self.time(),
                ask: Some(self.allocation()),
                to: Some(target("eth0")),
                from: None,
                described: None,
            }));
            ports.push(port);
        }
        let port = ports[0].clone();
        for which in ports.into_iter().chain([String::from("noport")]) {
            let described = self.described();
            self.push(C::UpdatePort(proto::UpdatePort {
                port: which.clone(),
                described,
            }));
            self.push(C::PointPort(proto::PointPort {
                port: which.clone(),
                to: Some(target("eth0")),
            }));
            self.push(C::AllowPort(proto::AllowPort {
                port: which,
                from: Some(model::AddressBlocks {
                    blocks: vec![format!("192.0.2.{}/32", round)],
                }),
            }));
        }
        self.push(C::PointPort(proto::PointPort {
            port: port.clone(),
            to: Some(target("eth9")),
        }));
        self.push(C::AllowPort(proto::AllowPort {
            port,
            from: Some(model::AddressBlocks {
                blocks: vec![String::from("not a block")],
            }),
        }));
    }

    fn covered_gateways(&mut self, round: u64, machine: &str) {
        let id = self.another(GATEWAYS);
        let gateway = format!("gw{id}");
        self.push(C::CreateGateway(proto::CreateGateway {
            id: gateway.clone(),
            made: self.time(),
            ask: Some(self.allocation()),
            to: Some(String::from(machine)),
            from: None,
            keys: Vec::new(),
            host_key: Some(proto::gateway::HostKey {
                key: format!("ssh-ed25519 KEY{id}"),
                fingerprint: format!("SHA256:{id}"),
            }),
            sealed_host_key: vec![id as u8; 16],
            described: None,
        }));
        let second = self.another(GATEWAYS);
        self.push(C::CreateGateway(proto::CreateGateway {
            id: format!("gw{second}"),
            made: self.time(),
            ask: Some(self.allocation()),
            to: Some(String::from(machine)),
            from: None,
            keys: Vec::new(),
            host_key: Some(proto::gateway::HostKey {
                key: format!("ssh-ed25519 KEY{second}"),
                fingerprint: format!("SHA256:{second}"),
            }),
            sealed_host_key: vec![second as u8; 16],
            described: None,
        }));
        let key = |at: u64| proto::NewSshKey {
            id: format!("sshkey{id}-{at}"),
            made: None,
            key: format!("ssh-ed25519 USER{id}{at}"),
            fingerprint: format!("SHA256:user{id}"),
            users: vec![String::from("root")],
            described: None,
        };
        for which in [
            gateway.clone(),
            format!("gw{second}"),
            String::from("nogateway"),
        ] {
            let described = self.described();
            self.push(C::UpdateGateway(proto::UpdateGateway {
                gateway: which.clone(),
                described,
            }));
            self.push(C::PointGateway(proto::PointGateway {
                gateway: which.clone(),
                to: Some(String::from(machine)),
            }));
            self.push(C::AllowGateway(proto::AllowGateway {
                gateway: which.clone(),
                from: Some(model::AddressBlocks {
                    blocks: vec![format!("192.0.2.{}/32", round)],
                }),
            }));
            self.push(C::AuthorizeSshKey(proto::AuthorizeSshKey {
                gateway: which,
                key: Some(key(0)),
            }));
        }
        self.push(C::AuthorizeSshKey(proto::AuthorizeSshKey {
            gateway: gateway.clone(),
            key: Some(key(1)),
        }));
        for revoked in [format!("sshkey{id}-0"), String::from("nokey")] {
            self.push(C::RevokeSshKey(proto::RevokeSshKey {
                gateway: gateway.clone(),
                key: revoked,
            }));
        }
        self.push(C::PointGateway(proto::PointGateway {
            gateway,
            to: Some(String::from("nobody")),
        }));
    }

    fn covered_zones_and_hosts(&mut self, round: u64, machine: &str, on: &str) {
        let zone_id = self.another(ZONES);
        let zone = format!("zone{zone_id}");
        self.push(C::CreateZone(proto::CreateZone {
            id: zone.clone(),
            made: self.time(),
            domain: format!("zone{zone_id}.example"),
            name_servers: Vec::new(),
            described: None,
        }));
        for which in [zone.clone(), String::from("nozone")] {
            let described = self.described();
            self.push(C::UpdateZone(proto::UpdateZone {
                zone: which.clone(),
                described,
            }));
            for delegated in [true, false, true] {
                self.push(C::ZoneDelegated(proto::ZoneDelegated {
                    zone: which.clone(),
                    delegated,
                }));
            }
        }
        let other = self.another(HOSTS);
        self.push(C::CreateHost(proto::CreateHost {
            id: format!("host{other}"),
            made: self.time(),
            hostname: format!("h{other}.zone{zone_id}.example"),
            mode: proto::Mode::Http as i32,
            to: Some(proto::HostTarget {
                machine: String::from(machine),
                port: 8080,
            }),
            certificate: Some(proto::HostCertificate {
                choice: Some(proto::host_certificate::Choice::Issued(proto::IssuedFor {
                    id: format!("cert{other}"),
                    made: self.time(),
                    issuer: Some(self.issuer()),
                })),
            }),
            from: None,
            proxy_protocol: Some(true),
            described: None,
            wakes: None,
        }));
        let id = self.another(HOSTS);
        let host = format!("host{id}");
        self.push(C::CreateHost(proto::CreateHost {
            id: host.clone(),
            made: self.time(),
            hostname: format!("h{id}.zone{zone_id}.example"),
            mode: proto::Mode::Http as i32,
            to: Some(proto::HostTarget {
                machine: String::from(machine),
                port: 8080,
            }),
            certificate: Some(proto::HostCertificate {
                choice: Some(proto::host_certificate::Choice::Issued(proto::IssuedFor {
                    id: format!("cert{id}"),
                    made: self.time(),
                    issuer: Some(self.issuer()),
                })),
            }),
            from: None,
            proxy_protocol: None,
            described: None,
            wakes: Some(true),
        }));
        for which in [host.clone(), format!("host{other}"), String::from("nohost")] {
            let described = self.described();
            self.push(C::UpdateHost(proto::UpdateHost {
                host: which.clone(),
                described,
            }));
            self.push(C::PointHost(proto::PointHost {
                host: which.clone(),
                to: Some(proto::HostTarget {
                    machine: String::from(machine),
                    port: 8081,
                }),
            }));
            self.push(C::AllowHost(proto::AllowHost {
                host: which.clone(),
                from: Some(model::AddressBlocks {
                    blocks: vec![format!("192.0.2.{}/32", round)],
                }),
            }));
            for on in [true, false] {
                self.push(C::ProxyHost(proto::ProxyHost {
                    host: which.clone(),
                    on,
                }));
            }
            for resolves in [true, false, true] {
                self.push(C::HostResolved(proto::HostResolved {
                    host: which.clone(),
                    resolves,
                }));
            }
            self.push(C::CertifyHost(proto::CertifyHost {
                host: which,
                certificate: Some(proto::HostCertificate {
                    choice: Some(proto::host_certificate::Choice::Issued(proto::IssuedFor {
                        id: format!("cert{id}-again"),
                        made: self.time(),
                        issuer: Some(self.issuer()),
                    })),
                }),
            }));
        }
        self.push(C::CertifyHost(proto::CertifyHost {
            host: host.clone(),
            certificate: Some(proto::HostCertificate {
                choice: Some(proto::host_certificate::Choice::Certificate(String::from(
                    "nocert",
                ))),
            }),
        }));
        let wake = || proto::WakeForHost {
            host: host.clone(),
            machine: String::from(machine),
        };
        self.push(C::WakeForHost(wake()));
        self.push(C::HibernateMachine(proto::HibernateMachine {
            machine: String::from(machine),
        }));
        self.transition(machine, model::Phase::Hibernated, on);
        self.push(C::WakeForHost(proto::WakeForHost {
            host: host.clone(),
            machine: String::from("nobody"),
        }));
        self.push(C::WakeForHost(wake()));
        self.transition(machine, model::Phase::Running, on);
        self.push(C::RemoveHost(proto::RemoveHost { host }));
    }

    fn covered_credentials(&mut self, round: u64) {
        let id = self.another(CREDENTIALS);
        let credential = format!("cred{id}");
        self.push(C::CreateCredential(proto::CreateCredential {
            credential: Some(model::RegistryCredential {
                id: credential.clone(),
                registry: String::from("registry0.example"),
                username: format!("user{id}"),
                secret: None,
                name: credential.clone(),
                labels: std::collections::HashMap::new(),
                tags: Vec::new(),
                made: self.time(),
            }),
            sealed: vec![id as u8; 12],
        }));
        self.push(C::CreateCredential(proto::CreateCredential {
            credential: Some(model::RegistryCredential {
                id: credential.clone(),
                registry: String::from("registry0.example"),
                username: String::from("again"),
                secret: None,
                name: credential.clone(),
                labels: std::collections::HashMap::new(),
                tags: Vec::new(),
                made: self.time(),
            }),
            sealed: vec![1; 12],
        }));
        for which in [credential.clone(), String::from("nocred")] {
            let described = self.described();
            self.push(C::UpdateCredential(proto::UpdateCredential {
                credential: which,
                username: Some(format!("user{id}-{round}")),
                password: Some(proto::update_credential::Password::Sealed(vec![9; 12])),
                described,
            }));
        }
        self.push(C::RemoveCredential(proto::RemoveCredential { credential }));
    }

    fn covered_certificates(&mut self, round: u64) {
        let zone = self.made[ZONES].saturating_sub(1);
        let issued = format!("icert{round}x{}", self.dice.roll(1 << 20));
        let given = format!("gcert{round}x{}", self.dice.roll(1 << 20));
        let store = format!("s{}", self.made[STORES].saturating_sub(1));
        let secret = |name: &str| model::SecretRef {
            store: store.clone(),
            name: String::from(name),
        };
        let issuers = [
            self.issuer(),
            proto::IssuerChosen {
                name: String::from("issuer"),
                proof: proto::Proof::Http01 as i32,
            },
        ];
        for issuer in issuers {
            let described = self.described();
            self.push(C::IssueCertificate(proto::IssueCertificate {
                id: issued.clone(),
                made: self.time(),
                hostnames: vec![format!("app{round}.zone{zone}.example")],
                issuer: Some(issuer),
                described,
            }));
        }
        self.push(C::IssueCertificate(proto::IssueCertificate {
            id: format!("{issued}-none"),
            made: self.time(),
            hostnames: Vec::new(),
            issuer: Some(self.issuer()),
            described: None,
        }));
        for (key, hostnames) in [
            ("KEY", vec![format!("given{round}.zone{zone}.example")]),
            ("NOKEY", vec![format!("given{round}.zone{zone}.example")]),
            ("KEY", Vec::new()),
        ] {
            self.push(C::GivenCertificate(proto::GivenCertificate {
                id: given.clone(),
                made: self.time(),
                certificate: Some(secret("CERT")),
                key: Some(secret(key)),
                hostnames,
                expires: self.later(90 * 86_400),
                described: None,
            }));
        }
        for which in [issued.clone(), given.clone(), String::from("nocert")] {
            let described = self.described();
            self.push(C::UpdateCertificate(proto::UpdateCertificate {
                certificate: which.clone(),
                described,
            }));
            self.push(C::RenewCertificate(proto::RenewCertificate {
                certificate: which.clone(),
            }));
            self.push(C::CertificateOrdered(proto::CertificateOrdered {
                certificate: which.clone(),
                url: format!("https://acme.example/order/{round}"),
                key: vec![5; 16],
                at: self.now,
            }));
            let token = self.dice.roll(1 << 20);
            for answer in 0..2 {
                self.push(C::Prove(proto::Prove {
                    certificate: which.clone(),
                    dns: Vec::new(),
                    http: vec![
                        proto::Http01 {
                            token: format!("token{token}"),
                            answer: format!("answer{token}-{answer}"),
                            hostname: format!("app{round}.zone{zone}.example"),
                            certificate: which.clone(),
                        },
                        proto::Http01 {
                            token: format!("token{token}b"),
                            answer: format!("answer{token}b"),
                            hostname: format!("www{round}.zone{zone}.example"),
                            certificate: which.clone(),
                        },
                    ],
                }));
            }
            self.push(C::Proved(proto::Proved {
                certificate: which.clone(),
            }));
            self.push(C::CertificateFailed(proto::CertificateFailed {
                certificate: which.clone(),
                why: String::from("the order was refused"),
            }));
            for chain in ["-----BEGIN CERTIFICATE-----", ""] {
                self.push(C::CertificateIssued(proto::CertificateIssued {
                    certificate: which.clone(),
                    chain: String::from(chain),
                    key: vec![6; 16],
                    expires: self.later(90 * 86_400),
                }));
            }
        }
        let host = self.made[HOSTS].saturating_sub(1);
        for which in [format!("cert{host}"), issued, given, String::from("nocert")] {
            self.push(C::RemoveCertificate(proto::RemoveCertificate {
                certificate: which,
            }));
        }
    }

    fn covered_pairing(&mut self, round: u64) {
        let id = format!("cpairing{round}");
        let code = format!("CPAIR{round}");
        self.push(C::Pair(proto::Pair {
            pairing: Some(proto::WaitingPairing {
                id: id.clone(),
                code: code.clone(),
                what: None,
                since: self.time(),
                until: self.later(30 * 86_400),
                approved: None,
            }),
            made: self.time(),
        }));
        let session = Some(self.session());
        self.push(C::ApprovePairing(proto::ApprovePairing {
            code,
            session,
            token: vec![8; 16],
            made: self.time(),
        }));
        for _ in 0..2 {
            self.push(C::TakePairing(proto::TakePairing {
                pairing: id.clone(),
                made: self.time(),
            }));
        }
        self.people();
        let person = Some(self.person());
        self.push(C::StartSession(proto::StartSession {
            person,
            hash: Vec::new(),
            until: self.later(3_600),
        }));
        self.push(C::BeginSignIn(proto::BeginSignIn {
            attempt: None,
            made: self.time(),
        }));
        self.push(C::AcmeAccount(proto::AcmeAccount {
            issuer: String::new(),
            directory: String::from("https://acme.example/directory"),
            credentials: vec![1; 16],
        }));
        self.push(C::SetOwnNames(proto::SetOwnNames {
            names: vec![proto::set_own_names::Named {
                name: Some(proto::OwnName {
                    hostname: format!("*.own{round}.example"),
                    certificate: format!("owncert-wild{round}"),
                    ..Default::default()
                }),
                issuer: Some(self.issuer()),
            }],
            made: self.time(),
        }));
    }

    fn covered_many(&mut self, round: u64) {
        let disk = self.some_disk();
        let machine = self.some_machine();
        self.push(C::ReportedMany(proto::ReportedMany {
            reports: vec![
                proto::Reported {
                    reported: Some(Reported::Ready(proto::ReadyDisk {
                        disk,
                        size: 0,
                        says: None,
                    })),
                    ..Default::default()
                },
                proto::Reported {
                    reported: Some(Reported::Waiting(proto::reported::Waiting {
                        machine,
                        why: Some(format!("round {round}")),
                    })),
                    ..Default::default()
                },
            ],
        }));
        self.push(C::ReportedMany(proto::ReportedMany {
            reports: vec![proto::Reported::default()],
        }));
    }
}

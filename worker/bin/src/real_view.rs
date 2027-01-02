//! The worker's view of a state of the cluster, followed from the view of
//! the copy before by what the changes between the two touched: a change
//! costs the view the rows it touched and what is made of them, and the
//! whole state is read only when the view cannot follow it (the first view,
//! a copy made whole, or one that skipped more copies than a lineage keeps).

use virtax_cluster::lineage::Version;
use virtax_cluster::state::places::LayerKey as PlaceLayer;
use virtax_cluster::state::{LayerKey, Since, TouchedKeys};

use super::*;

type Machines = virtax_cluster::state::Machines;
type Regions = virtax_cluster::state::Regions;
type Volumes = virtax_cluster::state::Volumes;
type Layers = virtax_cluster::state::Layers;
type Disks = virtax_cluster::state::Disks;
type Members = virtax_cluster::state::Members;
type PoolPlaces = virtax_cluster::state::PoolPlaces;
type SecretStores = virtax_cluster::state::Stores;

/// Memory layers named, each with its place in the order a whole view takes them.
type NamedMemory = Vec<MemoryLayerName>;

/// The rows that name a memory layer: taken points' and regions'.
#[derive(Default)]
struct Naming {
    taken: BTreeSet<String>,
    regions: BTreeSet<(String, u64)>,
}

/// What is made of the kinds' rows besides the view, so that a touched row's
/// part of the view is taken out and made again without a walk.
#[derive(Default)]
struct Index {
    /// For each pool's key, the worker whose pieces it lists.
    pools: BTreeMap<String, NodeName>,
    /// For each pool size's key, the pool volume it sizes.
    sizes: BTreeMap<String, PoolVolumeName>,
    /// For each disk layer, the volumes whose chains name it; their table
    /// gives their order.
    named: BTreeMap<LayerName, BTreeSet<String>>,
    /// For each memory layer, the rows whose regions name it; their tables
    /// give their order.
    memory_named: BTreeMap<MemoryLayerName, Naming>,
    /// For each taken point, the memory layers its regions name, as indexed.
    taken_memory: BTreeMap<String, NamedMemory>,
    /// For each region's row, the memory layers it names, as indexed.
    region_memory: BTreeMap<(String, u64), NamedMemory>,
    /// For each machine, the point it starts from.
    machines: BTreeMap<String, Option<String>>,
    /// For each point, the machines that start from it; the cluster's
    /// order of them gives the one it is tied to.
    started_from: BTreeMap<String, BTreeSet<String>>,
    /// For each taken point, the machine it was taken of.
    taken: BTreeMap<String, String>,
    /// For each machine, the taken points taken of it.
    taken_of: BTreeMap<String, BTreeSet<String>>,
    /// For each listing's position, its place and the layer it is held or
    /// sealed for.
    listed: BTreeMap<u64, (String, u64, Option<PlaceLayer>)>,
    /// For each image's key, its layer; and how many images name each layer.
    images: BTreeMap<String, LayerName>,
    image_counts: BTreeMap<LayerName, usize>,
    /// The disks being made, for no worker yet.
    making: BTreeMap<VolumeName, state::Making>,
}

/// What the touched rows make dirty in the view.
#[derive(Default)]
struct Dirty {
    disk_layers: BTreeSet<LayerName>,
    memory_layers: BTreeSet<MemoryLayerName>,
    points: BTreeSet<String>,
    stated: BTreeSet<String>,
    machines: BTreeSet<String>,
    places: BTreeSet<(String, u64)>,
}

impl Dirty {
    fn layer(&mut self, agreed: &Agreed, layer: &PlaceLayer) {
        match layer {
            PlaceLayer::Disk(name) => {
                self.disk_layers.insert(LayerName::from(name.as_str()));
            }
            PlaceLayer::Memory(name) => {
                self.memory_layers
                    .insert(MemoryLayerName::from(name.as_str()));
            }
            PlaceLayer::State(point) => {
                self.stated.insert(point.clone());
                self.carried_by(agreed, point);
            }
            PlaceLayer::Unnamed => {}
        }
    }

    /// `point` and every point whose taking `point` carries.
    fn carried_by(&mut self, agreed: &Agreed, point: &String) {
        self.points.insert(point.clone());
        self.points.extend(
            agreed
                .table::<Carried>()
                .on::<ByHidden>(point)
                .map(|row| row.point.clone()),
        );
    }
}

/// The keys of `K` the changes of `since` touched; none for a kind taken in
/// whole, which [`Index::follows`] refuses before.
fn touched<K: virtax_cluster::state::Registered>(since: &Since) -> BTreeSet<K::Key> {
    match since.keys::<K>() {
        TouchedKeys::Some(keys) => keys,
        TouchedKeys::Whole => BTreeSet::new(),
    }
}

/// The places held or sealed for `layer` that are the first listed at
/// their place, in position order, as a whole view takes them.
fn first_places(agreed: &Agreed, layer: &PlaceLayer) -> Vec<(u64, Placed)> {
    let places = agreed.segments();
    places
        .on_key(layer)
        .filter(|(position, segment)| {
            places.at(&segment.on, segment.at).map(|(first, _)| first) == Some(*position)
        })
        .filter_map(|(position, segment)| {
            taken_place(segment).map(|(placed, _)| (position, placed))
        })
        .collect()
}

fn place_layer(segment: &cluster::Segment) -> Option<PlaceLayer> {
    let layer = match &segment.r#use {
        Some(segment::Use::Held(held)) => held.layer.as_ref(),
        Some(segment::Use::Sealed(sealed)) => sealed.layer.as_ref(),
        Some(segment::Use::Free(_)) | None => None,
    }?;
    Some(PlaceLayer::of(layer))
}

impl Index {
    /// The index of `agreed`, made by walking every kind it follows once.
    fn of(agreed: &Agreed, making: BTreeMap<VolumeName, state::Making>) -> Self {
        let mut index = Self {
            making,
            ..Self::default()
        };
        for (key, _, row) in agreed.table::<Pools>().keyed_placed() {
            index
                .pools
                .insert(key.clone(), NodeName::from(row.node.as_str()));
        }
        for (key, _, row) in agreed.table::<PoolSizes>().keyed_placed() {
            index
                .sizes
                .insert(key.clone(), PoolVolumeName::from(row.volume.as_str()));
        }
        for (key, _, row) in agreed.table::<Volumes>().keyed_placed() {
            index.index_volume(key, row, &mut Dirty::default());
        }
        for (key, _, row) in agreed.table::<PointsTaken>().keyed_placed() {
            index.index_taken(key, row, &mut Dirty::default());
        }
        for (key, _, row) in agreed.table::<Regions>().keyed_placed() {
            index.index_region(key, &row.region, &mut Dirty::default());
        }
        for (key, _, row) in agreed.table::<Machines>().keyed_placed() {
            index.index_machine(key, row, &mut Dirty::default());
        }
        for (position, segment) in agreed.segments().positioned() {
            index.listed.insert(
                position,
                (segment.on.clone(), segment.at, place_layer(segment)),
            );
        }
        for (key, _, row) in agreed.table::<Images>().keyed_placed() {
            index.index_image(key, Some(row));
        }
        index
    }

    fn index_volume(&mut self, key: &str, row: &cluster::Volume, dirty: &mut Dirty) {
        let (frozen, live) = chain(&row.chain);
        for layer in frozen.into_iter().chain(live) {
            self.named
                .entry(layer.clone())
                .or_default()
                .insert(key.to_owned());
            dirty.disk_layers.insert(layer);
        }
    }

    fn unindex_volume(&mut self, key: &str, old: Option<&Volume>, dirty: &mut Dirty) {
        let Some(old) = old else {
            return;
        };
        for layer in old.frozen.iter().chain(old.live.iter()) {
            if let Some(named) = self.named.get_mut(layer) {
                named.remove(key);
                if named.is_empty() {
                    self.named.remove(layer);
                }
            }
            dirty.disk_layers.insert(layer.clone());
        }
    }

    fn index_names(
        named: &mut BTreeMap<MemoryLayerName, Naming>,
        regions: impl Iterator<Item = Region>,
        by: impl Fn(&mut Naming),
        dirty: &mut Dirty,
    ) -> NamedMemory {
        let mut indexed = Vec::new();
        for (layer, _) in regions.flat_map(region_sizes) {
            by(named.entry(layer.clone()).or_default());
            dirty.memory_layers.insert(layer.clone());
            indexed.push(layer);
        }
        indexed
    }

    fn unindex_names(
        named: &mut BTreeMap<MemoryLayerName, Naming>,
        indexed: NamedMemory,
        by: impl Fn(&mut Naming),
        dirty: &mut Dirty,
    ) {
        for layer in indexed {
            if let Some(found) = named.get_mut(&layer) {
                by(found);
                if found.taken.is_empty() && found.regions.is_empty() {
                    named.remove(&layer);
                }
            }
            dirty.memory_layers.insert(layer);
        }
    }

    fn index_taken(&mut self, key: &str, row: &cluster::PointTaken, dirty: &mut Dirty) {
        let regions = row
            .taken
            .iter()
            .flat_map(|taken| taken.memory.iter().map(region));
        let indexed = Self::index_names(
            &mut self.memory_named,
            regions,
            |naming| {
                naming.taken.insert(key.to_owned());
            },
            dirty,
        );
        self.taken_memory.insert(key.to_owned(), indexed);
        let machine = String::from(taken_of(row));
        self.taken_of
            .entry(machine.clone())
            .or_default()
            .insert(key.to_owned());
        self.taken.insert(key.to_owned(), machine);
    }

    fn unindex_taken(&mut self, key: &String, dirty: &mut Dirty) {
        if let Some(indexed) = self.taken_memory.remove(key) {
            Self::unindex_names(
                &mut self.memory_named,
                indexed,
                |naming| {
                    naming.taken.remove(key);
                },
                dirty,
            );
        }
        if let Some(machine) = self.taken.remove(key)
            && let Some(points) = self.taken_of.get_mut(&machine)
        {
            points.remove(key);
            if points.is_empty() {
                self.taken_of.remove(&machine);
            }
        }
    }

    fn index_region(
        &mut self,
        key: &(String, u64),
        row: &cluster::MachineRegion,
        dirty: &mut Dirty,
    ) {
        let indexed = Self::index_names(
            &mut self.memory_named,
            std::iter::once(memory_region(row)),
            |naming| {
                naming.regions.insert(key.clone());
            },
            dirty,
        );
        self.region_memory.insert(key.clone(), indexed);
    }

    fn unindex_region(&mut self, key: &(String, u64), dirty: &mut Dirty) {
        if let Some(indexed) = self.region_memory.remove(key) {
            Self::unindex_names(
                &mut self.memory_named,
                indexed,
                |naming| {
                    naming.regions.remove(key);
                },
                dirty,
            );
        }
    }

    fn index_machine(&mut self, key: &str, row: &cluster::Placed, dirty: &mut Dirty) {
        if let Some(from) = &row.from {
            self.started_from
                .entry(from.clone())
                .or_default()
                .insert(key.to_owned());
            dirty.points.insert(from.clone());
        }
        self.machines.insert(key.to_owned(), row.from.clone());
    }

    fn unindex_machine(&mut self, key: &String, dirty: &mut Dirty) {
        let Some(from) = self.machines.remove(key) else {
            return;
        };
        if let Some(from) = from {
            if let Some(machines) = self.started_from.get_mut(&from) {
                machines.remove(key);
                if machines.is_empty() {
                    self.started_from.remove(&from);
                }
            }
            dirty.points.insert(from);
        }
    }

    fn index_image(&mut self, key: &String, row: Option<&cluster::ImageLayer>) {
        if let Some(layer) = self.images.remove(key)
            && let Some(count) = self.image_counts.get_mut(&layer)
        {
            *count -= 1;
            if *count == 0 {
                self.image_counts.remove(&layer);
            }
        }
        if let Some(row) = row {
            let layer = LayerName::from(row.layer.as_str());
            *self.image_counts.entry(layer.clone()).or_default() += 1;
            self.images.insert(key.clone(), layer);
        }
    }

    /// Whether [`Index::follow`] can follow `since`: not when a kind it
    /// follows was taken in whole on the way, nor when the secrets every
    /// machine's start reads changed.
    fn follows(&self, since: &Since) -> bool {
        [
            since.keys::<Pools>().is_whole(),
            since.keys::<PoolSizes>().is_whole(),
            since.keys::<Volumes>().is_whole(),
            since.keys::<Layers>().is_whole(),
            since.keys::<PointsTaken>().is_whole(),
            since.keys::<Regions>().is_whole(),
            since.keys::<Machines>().is_whole(),
            since.keys::<Points>().is_whole(),
            since.keys::<Carried>().is_whole(),
            since.keys::<PoolPlaces>().is_whole(),
            since.keys::<Images>().is_whole(),
            since.keys::<Makings>().is_whole(),
            since.keys::<Disks>().is_whole(),
            since.keys::<Members>().is_whole(),
            since
                .keys::<virtax_cluster::state::Replacements>()
                .is_whole(),
            since.keys::<virtax_cluster::state::Mergings>().is_whole(),
            !since.keys::<SecretStores>().is_empty(),
        ]
        .into_iter()
        .all(|refused| !refused)
    }

    /// Brings `state`, the view of the copy this index was made for, to the
    /// view of `agreed`, given what the changes between them touched; only
    /// when [`Index::follows`] says it can.
    fn follow(&mut self, agreed: &Agreed, since: &Since, fitted: &Fitted, state: &mut State) {
        let pools = touched::<Pools>(since);
        let sizes = touched::<PoolSizes>(since);
        let volumes = touched::<Volumes>(since);
        let layers = touched::<Layers>(since);
        let taken = touched::<PointsTaken>(since);
        let regions = touched::<Regions>(since);
        let machines = touched::<Machines>(since);
        let points = touched::<Points>(since);
        let carried = touched::<Carried>(since);
        let places = touched::<PoolPlaces>(since);
        let images = touched::<Images>(since);
        let replaced = touched::<virtax_cluster::state::Replacements>(since);
        // Few, and read whole again when any of them changed or the kind was
        // taken in whole.
        let claims = !matches!(
            since.keys::<virtax_cluster::state::Mergings>(),
            TouchedKeys::Some(keys) if keys.is_empty()
        );
        let asked_on = touched::<virtax_cluster::state::AskedOn>(since);
        let members = touched::<virtax_cluster::state::Members>(since);
        let makings = touched::<Makings>(since);
        let disks = touched::<Disks>(since);
        let mut dirty = Dirty::default();
        for key in &pools {
            if let Some(node) = self.pools.remove(key) {
                state.handed.remove(&node);
            }
            if let Some(row) = agreed.table::<Pools>().get(key) {
                let node = NodeName::from(row.node.as_str());
                state.handed.insert(node.clone(), stretches_of(row));
                self.pools.insert(key.clone(), node);
            }
        }
        for key in &sizes {
            if let Some(volume) = self.sizes.remove(key) {
                state.sizes.remove(&volume);
            }
            if let Some(row) = agreed.table::<PoolSizes>().get(key) {
                let volume = PoolVolumeName::from(row.volume.as_str());
                state.sizes.insert(volume.clone(), row.size);
                self.sizes.insert(key.clone(), volume);
            }
        }
        let table = agreed.table::<Volumes>();
        for key in &volumes {
            let name = VolumeName::from(key.as_str());
            let old = state.volumes.remove(&name);
            self.unindex_volume(key, old.as_ref(), &mut dirty);
            if let Some(row) = table.get(key) {
                self.index_volume(key, row, &mut dirty);
                state
                    .volumes
                    .insert(VolumeName::from(row.name.as_str()), volume_of(row));
            }
        }
        for key in &layers {
            match key {
                LayerKey::Disk(name) => {
                    dirty.disk_layers.insert(LayerName::from(name.as_str()));
                }
                LayerKey::Memory(name) => {
                    dirty
                        .memory_layers
                        .insert(MemoryLayerName::from(name.as_str()));
                }
                LayerKey::Absent | LayerKey::Unnamed | LayerKey::State(_) => {}
            }
        }
        let table = agreed.table::<PointsTaken>();
        for key in &taken {
            self.unindex_taken(key, &mut dirty);
            if let Some(row) = table.get(key) {
                self.index_taken(key, row, &mut dirty);
            }
            dirty.carried_by(agreed, key);
        }
        let table = agreed.table::<Regions>();
        for key in &regions {
            self.unindex_region(key, &mut dirty);
            if let Some(row) = table.get(key) {
                self.index_region(key, &row.region, &mut dirty);
            }
            dirty.machines.insert(key.0.clone());
        }
        let table = agreed.table::<Machines>();
        for key in &machines {
            self.unindex_machine(key, &mut dirty);
            if let Some(row) = table.get(key) {
                self.index_machine(key, row, &mut dirty);
            }
            dirty.machines.insert(key.clone());
            dirty
                .points
                .extend(self.taken_of.get(key).into_iter().flatten().cloned());
        }
        dirty.points.extend(points.iter().cloned());
        dirty.points.extend(carried.iter().cloned());
        let segments = agreed.segments();
        for position in &places {
            if let Some((on, at, layer)) = self.listed.remove(position) {
                if let Some(layer) = &layer {
                    dirty.layer(agreed, layer);
                }
                dirty.places.insert((on, at));
            }
            if let Some(segment) = segments.get(*position) {
                let layer = place_layer(segment);
                if let Some(layer) = &layer {
                    dirty.layer(agreed, layer);
                }
                dirty.places.insert((segment.on.clone(), segment.at));
                self.listed
                    .insert(*position, (segment.on.clone(), segment.at, layer));
            }
        }
        for (on, at) in std::mem::take(&mut dirty.places) {
            let first = segments.at(&on, at).map(|(_, segment)| segment);
            let placed = (PoolVolumeName::from(on.as_str()), at);
            match first.and_then(taken_place) {
                Some(_) => state.occupied.insert(placed),
                None => state.occupied.remove(&placed),
            };
            if let Some(layer) = first.and_then(place_layer) {
                dirty.layer(agreed, &layer);
            }
        }
        for key in &images {
            let old = self.images.get(key).cloned();
            self.index_image(key, agreed.table::<Images>().get(key));
            match agreed.table::<Images>().get(key) {
                Some(row) => {
                    state
                        .image_rows
                        .insert(row.digest.clone(), super::image_row(row));
                }
                None => {
                    state.image_rows.retain(|digest, _| digest != key);
                }
            }
            if let Some(old) = old
                && !self.image_counts.contains_key(&old)
            {
                state.images.remove(&old);
            }
            if let Some(layer) = self.images.get(key) {
                state.images.insert(layer.clone());
            }
        }
        // Few, and read whole again when any of them changed.
        if !replaced.is_empty() {
            state.replaced = super::replaced_of(agreed);
        }
        if claims {
            state.claims = super::claims_of(agreed);
        }
        if !asked_on.is_empty() {
            state.asked_on = super::asked_on_of(agreed);
        }
        if !members.is_empty() {
            state.members = Some(super::members_of(agreed));
        }
        for layer in &dirty.disk_layers {
            self.disk_layer(agreed, layer, state);
        }
        for layer in &dirty.memory_layers {
            self.memory_layer(agreed, layer, state);
        }
        for point in &dirty.stated {
            let id = PointId::from(point.as_str());
            match first_places(agreed, &PlaceLayer::State(point.clone())).is_empty() {
                true => state.stated.remove(&id),
                false => state.stated.insert(id),
            };
        }
        let stores = Stores {
            kek: fitted.kek.as_ref(),
            stores: agreed.table::<SecretStores>(),
        };
        for machine in &dirty.machines {
            let id = MachineId::from(machine.as_str());
            match agreed.table::<Machines>().get(machine) {
                Some(placed) => {
                    put_machine(state, id, machine_of(agreed, placed, fitted, &stores));
                }
                None => {
                    state.unfilled.remove(&id);
                    state.machines.remove(&id);
                }
            }
        }
        for point in &dirty.points {
            self.point(agreed, point, fitted, state);
        }
        let shaping = !volumes.is_empty()
            || !layers.is_empty()
            || !places.is_empty()
            || !disks.is_empty()
            || !images.is_empty();
        if !makings.is_empty() || (shaping && !agreed.table::<Makings>().is_empty()) {
            self.making = makings_of(agreed, state, &stores);
        }
    }

    fn disk_layer(&self, agreed: &Agreed, layer: &LayerName, state: &mut State) {
        let segments: Vec<Placed> = first_places(agreed, &PlaceLayer::Disk(layer.0.clone()))
            .into_iter()
            .map(|(_, placed)| placed)
            .collect();
        let stored = agreed
            .table::<Layers>()
            .get(&LayerKey::Disk(layer.0.clone()));
        let last = self
            .named
            .get(layer)
            .and_then(|named| agreed.table::<Volumes>().in_order_of(named).next_back())
            .map(|row| chain(&row.chain).1.as_ref() == Some(layer));
        if stored.is_none() && last.is_none() && segments.is_empty() {
            state.layers.remove(layer);
            return;
        }
        let is = match (stored.is_some_and(|stored| stored.whole), last) {
            (true, _) => LayerIs::Frozen { whole: true },
            (false, Some(true)) => LayerIs::Live { pushed: 0 },
            (false, Some(false) | None) => LayerIs::Frozen { whole: false },
        };
        state.layers.insert(layer.clone(), Layer { is, segments });
    }

    fn memory_layer(&self, agreed: &Agreed, layer: &MemoryLayerName, state: &mut State) {
        let segments: Vec<Placed> = first_places(agreed, &PlaceLayer::Memory(layer.0.clone()))
            .into_iter()
            .map(|(_, placed)| placed)
            .collect();
        match segments.is_empty() {
            true => state.memory_placed.remove(layer),
            false => state.memory_placed.insert(layer.clone()),
        };
        let Some(stored) = agreed
            .table::<Layers>()
            .get(&LayerKey::Memory(layer.0.clone()))
        else {
            state.memory.remove(layer);
            return;
        };
        let size = self
            .memory_named
            .get(layer)
            .and_then(|naming| Self::last_size(agreed, naming, layer))
            .unwrap_or(0);
        state.memory.insert(
            layer.clone(),
            MemoryLayer {
                size,
                segments,
                whole: stored.whole,
                here: stored
                    .here
                    .iter()
                    .map(|node| node.as_str().into())
                    .collect(),
            },
        );
    }

    /// The size the last region naming `layer` gives it, the regions' rows
    /// after the taken points', each in its table's order, as a whole view
    /// takes them.
    fn last_size(agreed: &Agreed, naming: &Naming, layer: &MemoryLayerName) -> Option<u64> {
        let named = |region: Region| {
            region_sizes(region)
                .filter(|(named, _)| named == layer)
                .map(|(_, size)| size)
                .last()
        };
        let by_region = agreed
            .table::<Regions>()
            .in_order_of(&naming.regions)
            .next_back()
            .and_then(|row| named(memory_region(&row.region)));
        by_region.or_else(|| {
            agreed
                .table::<PointsTaken>()
                .in_order_of(&naming.taken)
                .next_back()
                .and_then(|row| {
                    row.taken
                        .iter()
                        .flat_map(|taken| taken.memory.iter().map(region))
                        .filter_map(named)
                        .next_back()
                })
        })
    }

    fn point(&self, agreed: &Agreed, point: &String, fitted: &Fitted, state: &mut State) {
        let id = PointId::from(point.as_str());
        let made = match agreed.table::<Points>().get(point) {
            Some(listed) => Some(listed_point(agreed, listed, fitted)),
            None => agreed.table::<PointsTaken>().get(point).and_then(|found| {
                let tied = self.started_from.get(point).and_then(|machines| {
                    agreed
                        .in_taken_order::<Machines>(
                            agreed.table::<Machines>().in_order_of(machines),
                        )
                        .into_iter()
                        .next()
                });
                taken_point(agreed, found, tied, fitted)
            }),
        };
        let Some(mut made) = made else {
            state.points.remove(&id);
            return;
        };
        let mut places = first_places(agreed, &PlaceLayer::State(point.clone()));
        if let Some(carried) = agreed.table::<Carried>().get(point) {
            places.extend(first_places(
                agreed,
                &PlaceLayer::State(carried.hidden.clone()),
            ));
            places.sort_by_key(|(position, _)| *position);
        }
        made.segments = places.into_iter().map(|(_, placed)| placed).collect();
        state.points.insert(id, made);
    }
}

/// The worker's view of one copy of the cluster's state, and what follows
/// it to the next.
pub(super) struct Follower {
    of: Arc<Agreed>,
    version: Version,
    view: Arc<State>,
    index: Index,
}

/// What a view takes from the worker it is of, beside the cluster's state:
/// its stretches, and whether it makes the disks being made.
pub(super) type Finish<'a> = dyn Fn(&Agreed, &mut State, &BTreeMap<VolumeName, state::Making>) + 'a;

impl Follower {
    /// The view of `of`, made whole.
    pub(super) fn whole(
        of: Arc<Agreed>,
        version: Version,
        fitted: &Fitted,
        finish: &Finish<'_>,
    ) -> Self {
        let mut state = from_cluster(&of, fitted);
        let making = std::mem::take(&mut state.making);
        let index = Index::of(&of, making);
        finish(&of, &mut state, &index.making);
        Self {
            of,
            version,
            view: Arc::new(state),
            index,
        }
    }

    pub(super) fn of(&self) -> &Arc<Agreed> {
        &self.of
    }

    pub(super) fn version(&self) -> Version {
        self.version
    }

    pub(super) fn view(&self) -> Arc<State> {
        Arc::clone(&self.view)
    }

    /// Follows the view to `of`, `since` being what the changes from the
    /// copy it is of touched; says whether it could. The view is changed in
    /// place when no reader holds it any longer, and copied first otherwise.
    pub(super) fn follow(
        &mut self,
        of: Arc<Agreed>,
        version: Version,
        since: &Since,
        fitted: &Fitted,
        finish: &Finish<'_>,
    ) -> bool {
        if !self.index.follows(since) {
            return false;
        }
        let state = Arc::make_mut(&mut self.view);
        self.index.follow(&of, since, fitted, state);
        finish(&of, state, &self.index.making);
        self.of = of;
        self.version = version;
        true
    }
}

#[cfg(test)]
#[path = "real_view_tests.rs"]
mod tests;

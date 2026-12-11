use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use aya::maps::lpm_trie::{Key, LpmTrie};
use aya::maps::{Array, HashMap as Table, Map, MapData, MapError};
use tracing::{debug, warn};
use virtax_network_maps::{Address, names, node};

use crate::Error;
use crate::netlink::{AddressChanges, Here, Netlink, Range};

/// The map of the cluster's nodes and of this host's own addresses, as the
/// packet programs read it: one lookup says whether an address is a node's,
/// this host's, or neither. The nodes come from the routes, this host's
/// addresses from the kernel; the ranges the kernel delivers here that are
/// wider than one address are kept apart, and counted.
pub(crate) struct Nodes {
    map: Table<MapData, Address, u8>,
    wide: LpmTrie<MapData, Address, u8>,
    held: Array<MapData, u32>,
    nodes: HashSet<Address>,
    here: Here,
}

fn failed(name: &'static str) -> impl Fn(MapError) -> Error {
    move |source| Error::Map { name, source }
}

fn not_kept(name: &'static str, what: String) -> impl FnOnce(MapError) -> Error {
    move |source| Error::NotKept { name, what, source }
}

fn pinned(pins: &Path, name: &'static str) -> Result<Map, Error> {
    let data = MapData::from_pin(pins.join(name)).map_err(failed(name))?;
    Map::from_map_data(data).map_err(failed(name))
}

fn key(range: Range) -> Key<Address> {
    Key::new(u32::from(range.length), range.first.octets())
}

impl Nodes {
    /// The pinned maps under `pins`, their nodes as they hold them, with
    /// `here` made this host's own before anything no longer here is let go.
    pub(crate) fn open(pins: &Path, here: &Here) -> Result<Self, Error> {
        let map: Table<MapData, Address, u8> =
            Table::try_from(pinned(pins, names::NODES)?).map_err(failed(names::NODES))?;
        let wide = LpmTrie::try_from(pinned(pins, names::WIDE)?).map_err(failed(names::WIDE))?;
        let held =
            Array::try_from(pinned(pins, names::WIDE_HELD)?).map_err(failed(names::WIDE_HELD))?;
        let nodes = map
            .iter()
            .filter_map(Result::ok)
            .filter(|(_, kind)| kind & node::NODE != 0)
            .map(|(address, _)| address)
            .collect();
        let mut opened = Self {
            map,
            wide,
            held,
            nodes,
            here: Here::default(),
        };
        opened.here(here)?;
        Ok(opened)
    }

    pub(crate) fn nodes(&mut self, nodes: HashSet<Address>) -> Result<(), Error> {
        self.nodes = nodes;
        self.bring()
    }

    pub(crate) fn here(&mut self, here: &Here) -> Result<(), Error> {
        self.here.clone_from(here);
        self.bring()
    }

    fn bring(&mut self) -> Result<(), Error> {
        let mut wanted: HashMap<Address, u8> = HashMap::new();
        for address in &self.nodes {
            *wanted.entry(*address).or_default() |= node::NODE;
        }
        for address in &self.here.addresses {
            *wanted.entry(address.octets()).or_default() |= node::HERE;
        }
        let current: HashMap<Address, u8> = self
            .map
            .iter()
            .collect::<Result<_, _>>()
            .map_err(failed(names::NODES))?;
        for (address, kind) in &wanted {
            if current.get(address) != Some(kind) {
                self.map
                    .insert(address, kind, 0)
                    .map_err(not_kept(names::NODES, Ipv4Addr::from(*address).to_string()))?;
            }
        }
        let ranges: Vec<Range> = self
            .wide
            .keys()
            .filter_map(Result::ok)
            .map(|key| Range {
                first: Ipv4Addr::from(key.data()),
                length: u8::try_from(key.prefix_len()).unwrap_or(u8::MAX),
            })
            .collect();
        for range in &self.here.ranges {
            if !ranges.contains(range) {
                self.wide
                    .insert(&key(*range), &node::HERE, 0)
                    .map_err(not_kept(names::WIDE, range.to_string()))?;
            }
        }
        let count = u32::try_from(self.here.ranges.len()).unwrap_or(u32::MAX);
        if count != 0 {
            self.held
                .set(0, &count, 0)
                .map_err(failed(names::WIDE_HELD))?;
        }
        for range in ranges
            .iter()
            .filter(|range| !self.here.ranges.contains(range))
        {
            match self.wide.remove(&key(*range)) {
                Ok(()) | Err(MapError::KeyNotFound) => {}
                Err(source) => return Err(failed(names::WIDE)(source)),
            }
        }
        if count == 0 {
            self.held.set(0, &0, 0).map_err(failed(names::WIDE_HELD))?;
        }
        for address in current
            .keys()
            .filter(|address| !wanted.contains_key(*address))
        {
            match self.map.remove(address) {
                Ok(()) | Err(MapError::KeyNotFound) => {}
                Err(source) => return Err(failed(names::NODES)(source)),
            }
        }
        Ok(())
    }
}

pub(crate) fn lock(nodes: &Mutex<Nodes>) -> MutexGuard<'_, Nodes> {
    nodes.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Keeps this host's addresses in [`Nodes`] as the kernel changes them,
/// until dropped.
pub(crate) struct Watch {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Watch {
    pub(crate) fn start(nodes: Arc<Mutex<Nodes>>, mut changes: AddressChanges) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("host addresses".to_owned())
            .spawn(move || {
                let mut netlink = None;
                follow(
                    &stopping,
                    || changes.changed(),
                    || {
                        let read = match netlink.as_mut() {
                            Some(netlink) => Netlink::every_address(netlink),
                            None => Netlink::open().and_then(|mut opened| {
                                let read = opened.every_address();
                                netlink = Some(opened);
                                read
                            }),
                        };
                        if read.is_err() {
                            netlink = None;
                        }
                        read
                    },
                    |here| lock(&nodes).here(here),
                );
            })
            .ok();
        if thread.is_none() {
            warn!(
                "no thread could be started to follow the host's addresses: only those it had when the network opened are kept from the machines"
            );
        }
        Self { stop, thread }
    }
}

/// Until `stopping`, reads the host's addresses with `read` whenever
/// `changed` says they changed, and brings them with `bring`; a read or a
/// bringing that fails is done again at each wait until it works, change or
/// not, so that no change is lost to it.
pub(crate) fn follow(
    stopping: &AtomicBool,
    mut changed: impl FnMut() -> bool,
    mut read: impl FnMut() -> Result<Here, Error>,
    mut bring: impl FnMut(&Here) -> Result<(), Error>,
) {
    let mut owed = false;
    while !stopping.load(Ordering::Relaxed) {
        if !changed() && !owed {
            continue;
        }
        let done = read().and_then(|here| {
            bring(&here)?;
            Ok(here)
        });
        match done {
            Ok(here) => {
                owed = false;
                debug!(
                    addresses = here.addresses.len(),
                    ranges = here.ranges.len(),
                    "the host's addresses are kept from the machines"
                );
            }
            Err(error) => {
                if !owed {
                    warn!(%error, "the host's addresses changed and could not be kept from the machines: tried again until they are, the last ones kept meanwhile");
                }
                owed = true;
            }
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::atomic::AtomicUsize;

    use super::*;

    #[test]
    fn a_read_that_fails_is_done_again_without_another_change() {
        let stopping = Arc::new(AtomicBool::new(false));
        let reads = AtomicUsize::new(0);
        let brought = Mutex::new(Vec::new());
        let mut told = false;
        let mut waits = 0;
        follow(
            &stopping,
            || {
                waits += 1;
                if waits > 20 {
                    stopping.store(true, Ordering::Relaxed);
                }
                !std::mem::replace(&mut told, true)
            },
            || match reads.fetch_add(1, Ordering::SeqCst) {
                0 => Err(Error::Netlink {
                    action: "reading the host's addresses".to_owned(),
                    source: std::io::Error::other("the kernel had no room"),
                }),
                _ => Ok(Here {
                    addresses: BTreeSet::from([Ipv4Addr::new(192, 0, 2, 1)]),
                    ranges: BTreeSet::new(),
                }),
            },
            |here| {
                brought
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(here.clone());
                Ok(())
            },
        );
        assert_eq!(reads.load(Ordering::SeqCst), 2);
        assert_eq!(
            brought.lock().unwrap_or_else(PoisonError::into_inner).len(),
            1
        );
    }
}

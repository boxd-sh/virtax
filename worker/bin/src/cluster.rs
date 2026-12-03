use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tokio::sync::watch;
use virtax_cluster::Usage;

#[cfg(test)]
use crate::names::MachineId;
use crate::names::NodeName;
use crate::reported::{self, Reporting};
use crate::state::{AnyLayer, Change, Placed, Refused, State, Stretch};

pub trait Cluster: Send + Sync + 'static {
    fn node(&self) -> &NodeName;

    /// The cluster as this worker sees it: shared, made once for each change
    /// and given to everything that looks. The places of the pool this
    /// worker granted or gave back are in it once the cluster agrees them:
    /// what needs them before that has [`Cluster::granted_to`].
    fn state(&self) -> Arc<State>;

    /// The places of the pool this worker granted to `layer` that the
    /// agreed state does not hold yet: what an answer to the storage server
    /// adds to [`Cluster::state`], so that it never misses a place of a layer
    /// whose only trace is a grant still on its way.
    fn granted_to(&self, _layer: &AnyLayer) -> Vec<crate::state::Placed> {
        Vec::new()
    }

    /// The state as the cluster has agreed it, without this node's own
    /// reports that are still on their way. What another program is told
    /// to rely on, such as a point the storage server is to keep, is taken
    /// from it.
    fn agreed(&self) -> Arc<State> {
        self.state()
    }

    /// The incarnation and sequence of this worker's last report the cluster
    /// has agreed; nothing before it has agreed one.
    fn agreed_reports(&self) -> (u64, u64) {
        (0, 0)
    }

    fn changes(&self) -> watch::Receiver<u64>;

    fn position(&self) -> u64;

    /// A number that grows whenever this node's view of the state changes:
    /// a change agreed, or a report of this node's own made or forgotten,
    /// which moves the view without moving [`Cluster::position`].
    fn generation(&self) -> u64 {
        self.position()
    }

    fn register(&self, change: Change);

    fn decide(&self, change: Change) -> impl Future<Output = Result<(), String>> + Send;

    fn grant(&self, layer: &AnyLayer) -> impl Future<Output = Result<Placed, Refused>> + Send;

    fn usage(&self, usage: Usage) -> impl Future<Output = ()> + Send;

    /// Keeps how large each pool volume is, as this worker's storage server
    /// last said, for the worker to say to the cluster; a size only grows.
    fn sizes(&self, _sizes: std::collections::BTreeMap<String, u64>) {}

    /// Asks the cluster to hand this worker one more piece of the pool; once
    /// it answers, the piece is in [`State::handed`].
    fn room(&self) -> impl Future<Output = Result<(), String>> + Send {
        async { Err(String::from("no room of the pool is handed out here")) }
    }

    /// The places of the pool this worker granted that the agreed state does
    /// not hold yet: in use all the same, for asking room and giving it back.
    fn granted(&self) -> crate::state::Places {
        crate::state::Places::default()
    }

    /// Gives a piece of the pool this worker has no segment in back to the
    /// cluster.
    fn give_back(&self, piece: Stretch) -> impl Future<Output = Result<(), String>> + Send {
        async move {
            Err(format!(
                "{}:{}:{} cannot be given back here",
                piece.on.0, piece.from, piece.to
            ))
        }
    }

    fn routes(&self, _tap: &dyn Fn(&str, &str) -> String) -> Option<virtax_network::Routes> {
        None
    }

    fn directory(&self) -> crate::dns::Directory {
        crate::dns::Directory::default()
    }

    /// The machine placed on this node that has `address` on one of its nets.
    fn placed_at(&self, _address: &str) -> Option<virtax_cluster::proto::Placed> {
        None
    }

    /// The value of the secret `name` of the store `store`, when it exists.
    fn secret(&self, _store: &str, _name: &str) -> Option<Vec<u8>> {
        None
    }

    fn worker_at(&self, _worker: &NodeName) -> Option<std::net::Ipv4Addr> {
        None
    }

    fn peer(&self, _worker: &NodeName) -> Option<crate::peers::Client> {
        None
    }

    fn triggered(
        &self,
        _of: &crate::triggers::Subject,
        _through: u64,
    ) -> impl Future<Output = Option<crate::triggers::Triggered>> + Send {
        async { None }
    }

    fn keep_triggers(
        &self,
        _through: u64,
        _relevant: &(dyn Fn(&crate::triggers::Subject) -> bool + Sync),
    ) -> impl Future<Output = ()> + Send {
        async {}
    }
}

pub struct Local {
    node: NodeName,
    path: PathBuf,
    state: Arc<Mutex<State>>,
    changed: Arc<watch::Sender<u64>>,
    usage: Mutex<Option<Usage>>,
    #[cfg(test)]
    stayed: Mutex<Vec<(MachineId, String)>>,
    #[cfg(test)]
    registered: Mutex<Vec<Change>>,
}

impl Local {
    pub fn open(
        node: NodeName,
        path: PathBuf,
        empty: impl FnOnce() -> State,
    ) -> anyhow::Result<Self> {
        let state = match path.exists() {
            true => serde_json::from_slice(&std::fs::read(&path)?)?,
            false => empty(),
        };
        store(&state, &path)?;
        Ok(Self {
            node,
            path,
            state: Arc::new(Mutex::new(state)),
            changed: Arc::new(watch::Sender::new(0)),
            usage: Mutex::new(None),
            #[cfg(test)]
            stayed: Mutex::default(),
            #[cfg(test)]
            registered: Mutex::default(),
        })
    }

    /// Every change registered here, in order.
    #[cfg(test)]
    pub fn registered(&self) -> Vec<Change> {
        self.registered
            .lock()
            .expect("the changes are not poisoned")
            .clone()
    }

    /// Why each move or hibernation reported called off was, in order.
    #[cfg(test)]
    pub fn stayed(&self) -> Vec<(MachineId, String)> {
        self.stayed
            .lock()
            .expect("the reasons are not poisoned")
            .clone()
    }

    #[cfg(test)]
    pub fn told_usage(&self) -> Option<Usage> {
        *self.usage.lock().expect("the usage is not poisoned")
    }

    /// Another worker on the same stand-in: it shares the state, and the pool
    /// with it.
    #[cfg(test)]
    pub fn beside(&self, node: NodeName) -> Self {
        Self {
            node,
            path: self.path.clone(),
            state: Arc::clone(&self.state),
            changed: Arc::clone(&self.changed),
            usage: Mutex::new(None),
            stayed: Mutex::default(),
            registered: Mutex::default(),
        }
    }

    pub fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> anyhow::Result<T> {
        let mut state = self.state.lock().expect("the state is not poisoned");
        let mut changed = state.clone();
        let answer = change(&mut changed);
        if changed != *state {
            store(&changed, &self.path)?;
            *state = changed;
            drop(state);
            self.changed.send_modify(|generation| *generation += 1);
        }
        Ok(answer)
    }

    pub fn latest_usage(&self) -> Option<Usage> {
        *self.usage.lock().expect("the usage is not poisoned")
    }
}

fn proposing(reporting: &Reporting) {
    match reporting {
        Reporting::Reported(reported) => tracing::debug!(?reported, "proposed"),
        Reporting::Lacking(what) => {
            tracing::debug!(
                what,
                "the cluster has no change for this; kept by the stand-in alone"
            )
        }
        Reporting::Unreported => {}
    }
}

fn store(state: &State, path: &Path) -> anyhow::Result<()> {
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory)?;
    }
    let temporary = PathBuf::from(format!("{}.new", path.display()));
    std::fs::write(&temporary, serde_json::to_vec_pretty(state)?)?;
    std::fs::rename(&temporary, path)?;
    Ok(())
}

impl Cluster for Local {
    fn node(&self) -> &NodeName {
        &self.node
    }

    fn state(&self) -> Arc<State> {
        Arc::new(
            self.state
                .lock()
                .expect("the state is not poisoned")
                .clone(),
        )
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    fn position(&self) -> u64 {
        *self.changed.borrow()
    }

    fn register(&self, change: Change) {
        proposing(&reported::reporting(&change));
        #[cfg(test)]
        self.registered
            .lock()
            .expect("the changes are not poisoned")
            .push(change.clone());
        #[cfg(test)]
        if let Change::Stayed { machine, why, .. } = &change {
            self.stayed
                .lock()
                .expect("the reasons are not poisoned")
                .push((machine.clone(), why.clone()));
        }
        match self.change(|state| state.apply(&change)) {
            Ok(Ok(())) => tracing::info!(?change, "registered"),
            Ok(Err(refused)) => {
                tracing::warn!(?change, %refused, "the cluster turned a change down")
            }
            Err(error) => tracing::error!(?change, "cannot keep the state: {error:#}"),
        }
    }

    async fn decide(&self, change: Change) -> Result<(), String> {
        proposing(&reported::reporting(&change));
        match self.change(|state| state.apply(&change)) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(refused)) => Err(refused.to_string()),
            Err(error) => Err(format!("cannot keep the state: {error:#}")),
        }
    }

    async fn grant(&self, layer: &AnyLayer) -> Result<Placed, Refused> {
        let node = self.node.clone();
        let placed = self
            .change(|state| state.grant(layer, &node))
            .map_err(|error| Refused::Wrong(format!("cannot keep the state: {error:#}")))??;
        proposing(&reported::granted(&placed, layer));
        Ok(placed)
    }

    async fn usage(&self, usage: Usage) {
        tracing::debug!(?usage, "usage");
        *self.usage.lock().expect("the usage is not poisoned") = Some(usage);
    }

    async fn room(&self) -> Result<(), String> {
        let node = self.node.clone();
        let handed = self
            .change(|state| state.hand_out(&node))
            .map_err(|error| format!("cannot keep the state: {error:#}"))?
            .map_err(|refused| refused.to_string())?;
        tracing::info!(node = %self.node, on = %handed.on, from = handed.from, to = handed.to, "the stand-in hands a piece of the pool");
        Ok(())
    }

    async fn give_back(&self, piece: Stretch) -> Result<(), String> {
        let node = self.node.clone();
        self.change(|state| state.take_back(&node, &piece))
            .map_err(|error| format!("cannot keep the state: {error:#}"))?
            .map_err(|refused| refused.to_string())?;
        tracing::info!(node = %self.node, on = %piece.on, from = piece.from, to = piece.to, "a piece of the pool is given back to the stand-in");
        Ok(())
    }
}

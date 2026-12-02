use anyhow::Context;
use virtax_host_module as module;
use virtax_machine::Bytes;

use crate::names::{MemoryLayerName, RegionName};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    pub name: RegionName,
    pub under: Vec<MemoryLayerName>,
    pub own: MemoryLayerName,
}

/// How a layer to be received is found: made now, or held already from an
/// earlier try, in which case it is filled again whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Received {
    Made,
    HeldAlready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Missing,
    InUse,
}

pub trait Memory: Send + Sync + 'static {
    fn create(
        &self,
        size: u64,
        over: &[MemoryLayerName],
        own: &MemoryLayerName,
    ) -> anyhow::Result<Made>;

    fn map(&self, region: &RegionName, into: &str, at: u64) -> anyhow::Result<()>;

    fn freeze(&self, region: &RegionName, own: &MemoryLayerName) -> anyhow::Result<Made>;

    /// The shared layers `layers`, bottom to top, which lie one on the other
    /// under `region`, made into one named `as_` that takes their place.
    fn merge(
        &self,
        region: &RegionName,
        layers: &[MemoryLayerName],
        as_: &MemoryLayerName,
    ) -> anyhow::Result<Made>;

    fn receive(&self, layer: &MemoryLayerName, size: u64) -> anyhow::Result<Received>;

    fn remove(&self, region: &RegionName) -> anyhow::Result<Outcome>;

    fn forget(&self, layer: &MemoryLayerName) -> anyhow::Result<Outcome>;

    fn held(&self, layer: &MemoryLayerName) -> anyhow::Result<u64>;
}

pub struct Module;

fn control() -> anyhow::Result<module::Control> {
    module::Control::open().context("the host module's control device does not open")
}

fn layer(name: &MemoryLayerName) -> anyhow::Result<module::MemoryLayerName> {
    Ok(module::MemoryLayerName::try_from(name.0.as_str())?)
}

fn region_name(name: &RegionName) -> anyhow::Result<module::RegionName> {
    Ok(module::RegionName::try_from(name.0.as_str())?)
}

impl From<module::Region> for Made {
    fn from(region: module::Region) -> Self {
        Self {
            name: region.name.as_str().into(),
            under: region
                .chain
                .under
                .iter()
                .map(|under| match under {
                    module::Under::Provided(name) | module::Under::Shared(name) => {
                        name.as_str().into()
                    }
                })
                .collect(),
            own: region.chain.own.as_str().into(),
        }
    }
}

impl Memory for Module {
    fn create(
        &self,
        size: u64,
        over: &[MemoryLayerName],
        own: &MemoryLayerName,
    ) -> anyhow::Result<Made> {
        let over = over.iter().map(layer).collect::<anyhow::Result<Vec<_>>>()?;
        Ok(control()?.create(Bytes(size), &over, &layer(own)?)??.into())
    }

    fn map(&self, region: &RegionName, into: &str, at: u64) -> anyhow::Result<()> {
        let into = module::MemoryName::try_from(into)?;
        control()?.map(&region_name(region)?, &into, Bytes(at))??;
        Ok(())
    }

    fn freeze(&self, region: &RegionName, own: &MemoryLayerName) -> anyhow::Result<Made> {
        Ok(control()?
            .freeze(&region_name(region)?, &layer(own)?)??
            .into())
    }

    fn merge(
        &self,
        region: &RegionName,
        layers: &[MemoryLayerName],
        as_: &MemoryLayerName,
    ) -> anyhow::Result<Made> {
        let layers = layers
            .iter()
            .map(layer)
            .collect::<anyhow::Result<Vec<_>>>()?;
        Ok(control()?
            .merge(&region_name(region)?, &layers, &layer(as_)?)??
            .into())
    }

    fn receive(&self, name: &MemoryLayerName, size: u64) -> anyhow::Result<Received> {
        Ok(match control()?.receive(&layer(name)?, Bytes(size))? {
            Ok(_) => Received::Made,
            Err(module::LayerExists { .. }) => Received::HeldAlready,
        })
    }

    fn remove(&self, region: &RegionName) -> anyhow::Result<Outcome> {
        Ok(match control()?.remove(&region_name(region)?)? {
            Ok(_) => Outcome::Done,
            Err(module::RemoveFailure::NoSuchRegion(_)) => Outcome::Missing,
            Err(module::RemoveFailure::RegionInUse(_)) => Outcome::InUse,
        })
    }

    fn forget(&self, name: &MemoryLayerName) -> anyhow::Result<Outcome> {
        Ok(match control()?.forget(&layer(name)?)? {
            Ok(_) => Outcome::Done,
            Err(module::ForgetFailure::NoSuchLayer(_)) => Outcome::Missing,
            Err(module::ForgetFailure::LayerInUse(_)) => Outcome::InUse,
        })
    }

    fn held(&self, name: &MemoryLayerName) -> anyhow::Result<u64> {
        let runs = control()?
            .holds(&layer(name)?)?
            .map_err(|_| anyhow::anyhow!("no such layer of memory {name}"))?;
        Ok(runs.iter().map(|run| run.size.0).sum())
    }
}

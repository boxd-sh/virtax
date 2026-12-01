use anyhow::Context;
use virtax_host_module as module;
use virtax_machine::Bytes;

use crate::names::{MemoryLayerName, RegionName};

pub struct Region {
    pub name: RegionName,
    pub under: Vec<MemoryLayerName>,
    pub own: MemoryLayerName,
}

pub struct Module(module::Control);

fn layer(name: &MemoryLayerName) -> anyhow::Result<module::MemoryLayerName> {
    Ok(module::MemoryLayerName::try_from(name.0.as_str())?)
}

fn region_name(name: &RegionName) -> anyhow::Result<module::RegionName> {
    Ok(module::RegionName::try_from(name.0.as_str())?)
}

impl From<module::Region> for Region {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Missing,
    InUse,
}

pub enum Present {
    Holds(u64),
    Absent,
}

impl Module {
    pub fn open() -> anyhow::Result<Self> {
        module::Control::open()
            .map(Self)
            .context("the host module's control device does not open")
    }

    pub fn create(
        &self,
        size: u64,
        over: &[MemoryLayerName],
        own: &MemoryLayerName,
    ) -> anyhow::Result<Region> {
        let over = over.iter().map(layer).collect::<anyhow::Result<Vec<_>>>()?;
        Ok(self.0.create(Bytes(size), &over, &layer(own)?)??.into())
    }

    pub fn map(&self, region: &RegionName, into: &str) -> anyhow::Result<()> {
        let into = module::MemoryName::try_from(into)?;
        self.0.map(&region_name(region)?, &into, Bytes(0))??;
        Ok(())
    }

    pub fn freeze(&self, region: &RegionName, own: &MemoryLayerName) -> anyhow::Result<Region> {
        Ok(self.0.freeze(&region_name(region)?, &layer(own)?)??.into())
    }

    pub fn receive(&self, name: &MemoryLayerName, size: u64) -> anyhow::Result<()> {
        self.0
            .receive(&layer(name)?, Bytes(size))?
            .with_context(|| format!("memory layer {name} cannot be received"))?;
        Ok(())
    }

    pub fn holds(&self, name: &MemoryLayerName) -> anyhow::Result<Present> {
        Ok(match self.0.holds(&layer(name)?)? {
            Ok(pages) => Present::Holds(pages.iter().map(|run| run.size.0).sum()),
            Err(module::NoSuchLayer { .. }) => Present::Absent,
        })
    }

    pub fn remove(&self, region: &RegionName) -> anyhow::Result<Outcome> {
        Ok(match self.0.remove(&region_name(region)?)? {
            Ok(_) => Outcome::Done,
            Err(module::RemoveFailure::NoSuchRegion(_)) => Outcome::Missing,
            Err(module::RemoveFailure::RegionInUse(_)) => Outcome::InUse,
        })
    }

    pub fn forget(&self, name: &MemoryLayerName) -> anyhow::Result<Outcome> {
        Ok(match self.0.forget(&layer(name)?)? {
            Ok(_) => Outcome::Done,
            Err(module::ForgetFailure::NoSuchLayer(_)) => Outcome::Missing,
            Err(module::ForgetFailure::LayerInUse(_)) => Outcome::InUse,
        })
    }
}

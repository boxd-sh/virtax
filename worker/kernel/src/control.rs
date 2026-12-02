use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;

use virtax_machine::{Bytes, HostFile};

use crate::abi::{self, Plain};
use crate::failures::{
    CreateFailure, Error, ExportFailure, ForgetFailure, FreezeFailure, LayerExists, LayerInUse,
    LayerIncomplete, MergeFailure, NoSuchLayer, NoSuchRegion, NotShared, NotTogether, RegionInUse,
    RemoveFailure, Unencodable, unknown,
};
use crate::names::{MemoryLayerName, MemoryName, RegionName, decoded};
use crate::pages::{Pages, counted, listed};
use crate::region::Region;
use crate::{CONTROL, PAGE, open_device};

fn path(file: &HostFile) -> Result<abi::Path, Unencodable> {
    let bytes = file.as_path().as_os_str().as_encoded_bytes();
    let mut encoded = [0; abi::PATH_SIZE];
    match bytes.len() {
        1..abi::PATH_SIZE if !bytes.contains(&0) => {
            encoded[..bytes.len()].copy_from_slice(bytes);
            Ok(encoded)
        }
        _ => Err(Unencodable::Path(file.clone())),
    }
}

pub struct Control(File);

impl Control {
    pub fn open() -> io::Result<Self> {
        Self::open_at(Path::new(CONTROL))
    }

    pub fn open_at(device: &Path) -> io::Result<Self> {
        open_device(device).map(Self)
    }

    pub fn import(
        &self,
        layer: &MemoryLayerName,
        from: &HostFile,
    ) -> Result<Result<MemoryLayerName, LayerExists>, Error<Unencodable>> {
        let mut argument = abi::Import::zeroed();
        argument.layer = layer.encode();
        argument.from = path(from).map_err(Error::Failed)?;
        // SAFETY: the argument is the struct this ioctl takes, and lives through the call.
        unsafe { abi::import(self.0.as_raw_fd(), &mut *argument) }.map_err(io::Error::from)?;
        Ok(match argument.failure {
            abi::NONE => Ok(layer.clone()),
            abi::LAYER_EXISTS => Err(LayerExists {
                layer: layer.clone(),
            }),
            other => return Err(unknown(other).into()),
        })
    }

    pub fn create(
        &self,
        size: Bytes,
        over: &[MemoryLayerName],
        own: &MemoryLayerName,
    ) -> Result<Result<Region, CreateFailure>, Error<Unencodable>> {
        if over.len() >= abi::MOST_LAYERS {
            return Err(Error::Failed(Unencodable::Deep));
        }
        let mut argument = abi::Create::zeroed();
        argument.size = size.0;
        argument.depth = u32::try_from(over.len()).map_err(|_| Error::Failed(Unencodable::Deep))?;
        for (slot, layer) in argument.over.iter_mut().zip(over) {
            *slot = layer.encode();
        }
        argument.own = own.encode();
        // SAFETY: the argument is the struct this ioctl takes, and lives through the call.
        unsafe { abi::create(self.0.as_raw_fd(), &mut *argument) }.map_err(io::Error::from)?;
        Ok(match argument.failure {
            abi::NONE => Ok(Region::decode(&argument.region)?),
            abi::NO_SUCH_LAYER => Err(CreateFailure::NoSuchLayer(NoSuchLayer {
                layer: MemoryLayerName(decoded(&argument.missing)),
            })),
            abi::LAYER_INCOMPLETE => Err(CreateFailure::LayerIncomplete(LayerIncomplete {
                layer: MemoryLayerName(decoded(&argument.missing)),
            })),
            abi::LAYER_EXISTS => Err(CreateFailure::LayerExists(LayerExists {
                layer: own.clone(),
            })),
            other => return Err(unknown(other).into()),
        })
    }

    pub fn export(
        &self,
        layer: &MemoryLayerName,
        to: &HostFile,
    ) -> Result<Result<MemoryLayerName, ExportFailure>, Error<Unencodable>> {
        let mut argument = abi::Export::zeroed();
        argument.layer = layer.encode();
        argument.to = path(to).map_err(Error::Failed)?;
        // SAFETY: the argument is the struct this ioctl takes, and lives through the call.
        unsafe { abi::export(self.0.as_raw_fd(), &mut *argument) }.map_err(io::Error::from)?;
        let layer = layer.clone();
        Ok(match argument.failure {
            abi::NONE => Ok(layer),
            abi::NOT_SHARED => Err(ExportFailure::NotShared(NotShared { layer })),
            abi::NO_SUCH_LAYER => Err(ExportFailure::NoSuchLayer(NoSuchLayer { layer })),
            other => return Err(unknown(other).into()),
        })
    }

    pub fn map(
        &self,
        region: &RegionName,
        into: &MemoryName,
        at: Bytes,
    ) -> io::Result<Result<RegionName, NoSuchRegion>> {
        let mut argument = abi::Map::zeroed();
        argument.region = region.encode();
        argument.into = into.encode();
        argument.at = at.0;
        // SAFETY: the argument is the struct this ioctl takes, and lives through the call.
        unsafe { abi::map(self.0.as_raw_fd(), &mut *argument) }?;
        Ok(match argument.failure {
            abi::NONE => Ok(region.clone()),
            abi::NO_SUCH_REGION => Err(NoSuchRegion {
                region: region.clone(),
            }),
            other => return Err(unknown(other)),
        })
    }

    pub fn freeze(
        &self,
        region: &RegionName,
        own: &MemoryLayerName,
    ) -> io::Result<Result<Region, FreezeFailure>> {
        let mut argument = abi::Freeze::zeroed();
        argument.region.name = region.encode();
        argument.own = own.encode();
        // SAFETY: the argument is the struct this ioctl takes, and lives through the call.
        unsafe { abi::freeze(self.0.as_raw_fd(), &mut *argument) }?;
        Ok(match argument.failure {
            abi::NONE => Ok(Region::decode(&argument.region)?),
            abi::NO_SUCH_REGION => Err(FreezeFailure::NoSuchRegion(NoSuchRegion {
                region: region.clone(),
            })),
            abi::LAYER_EXISTS => Err(FreezeFailure::LayerExists(LayerExists {
                layer: own.clone(),
            })),
            other => return Err(unknown(other)),
        })
    }

    /// The shared layers `layers`, bottom to top, which lie one on the other
    /// in the chain of `region`, made into one shared layer named `as_` that
    /// takes their place in this region's chain. The machine runs on
    /// meanwhile and sees no change; the layers stay for whatever else has
    /// them under it.
    pub fn merge(
        &self,
        region: &RegionName,
        layers: &[MemoryLayerName],
        as_: &MemoryLayerName,
    ) -> io::Result<Result<Region, MergeFailure>> {
        if layers.is_empty() || layers.len() > abi::MOST_LAYERS {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut argument = abi::Merge::zeroed();
        argument.region.name = region.encode();
        argument.as_ = as_.encode();
        argument.count = u32::try_from(layers.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
        for (into, layer) in argument.layers.iter_mut().zip(layers) {
            *into = layer.encode();
        }
        // SAFETY: the argument is the struct this ioctl takes, and lives through the call.
        unsafe { abi::merge(self.0.as_raw_fd(), &mut *argument) }?;
        Ok(match argument.failure {
            abi::NONE => Ok(Region::decode(&argument.region)?),
            abi::NO_SUCH_REGION => Err(MergeFailure::NoSuchRegion(NoSuchRegion {
                region: region.clone(),
            })),
            abi::NO_SUCH_LAYER => Err(MergeFailure::NoSuchLayer(NoSuchLayer {
                layer: MemoryLayerName(decoded(&argument.missing)),
            })),
            abi::LAYER_EXISTS => Err(MergeFailure::LayerExists(LayerExists {
                layer: as_.clone(),
            })),
            abi::NOT_TOGETHER => Err(MergeFailure::NotTogether(NotTogether {
                region: region.clone(),
            })),
            other => return Err(unknown(other)),
        })
    }

    pub fn written(
        &self,
        region: &RegionName,
        size: Bytes,
    ) -> io::Result<Result<Vec<Pages>, NoSuchRegion>> {
        let capacity = usize::try_from(size.0.div_ceil(PAGE).div_ceil(2) + 1)
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        let mut runs = vec![abi::Pages::default(); capacity];
        let mut argument = abi::Written::zeroed();
        argument.region = region.encode();
        argument.runs = runs.as_mut_ptr().addr() as u64;
        argument.capacity = capacity as u64;
        // SAFETY: the argument is the struct this ioctl takes and points at runs, which has room for capacity runs; both live through the call.
        unsafe { abi::written(self.0.as_raw_fd(), &mut *argument) }?;
        match argument.failure {
            abi::NONE => {}
            abi::NO_SUCH_REGION => {
                return Ok(Err(NoSuchRegion {
                    region: region.clone(),
                }));
            }
            other => return Err(unknown(other)),
        }
        runs.truncate(usize::try_from(argument.count).map_err(|_| io::ErrorKind::InvalidData)?);
        Ok(Ok(runs.iter().map(Pages::decode).collect()))
    }

    pub fn receive(
        &self,
        layer: &MemoryLayerName,
        size: Bytes,
    ) -> io::Result<Result<MemoryLayerName, LayerExists>> {
        let mut argument = abi::Receive::zeroed();
        argument.layer = layer.encode();
        argument.size = size.0;
        // SAFETY: the argument is the struct this ioctl takes, and lives through the call.
        unsafe { abi::receive(self.0.as_raw_fd(), &mut *argument) }?;
        Ok(match argument.failure {
            abi::NONE => Ok(layer.clone()),
            abi::LAYER_EXISTS => Err(LayerExists {
                layer: layer.clone(),
            }),
            other => return Err(unknown(other)),
        })
    }

    pub fn holds(&self, layer: &MemoryLayerName) -> io::Result<Result<Vec<Pages>, NoSuchLayer>> {
        listed(|runs| {
            let mut argument = abi::Holds::zeroed();
            argument.layer = layer.encode();
            argument.runs = runs.as_mut_ptr().addr() as u64;
            argument.capacity = runs.len() as u64;
            // SAFETY: the argument is the struct this ioctl takes and points at runs, which has room for capacity runs; both live through the call.
            let answer = unsafe { abi::holds(self.0.as_raw_fd(), &mut *argument) };
            let count = counted(answer, argument.count)?;
            match argument.failure {
                abi::NONE => Ok(Ok(count)),
                abi::NO_SUCH_LAYER => Ok(Err(NoSuchLayer {
                    layer: layer.clone(),
                })),
                other => Err(unknown(other)),
            }
        })
    }

    pub fn remove(&self, region: &RegionName) -> io::Result<Result<RegionName, RemoveFailure>> {
        let mut argument = abi::Remove::zeroed();
        argument.region = region.encode();
        // SAFETY: the argument is the struct this ioctl takes, and lives through the call.
        unsafe { abi::remove(self.0.as_raw_fd(), &mut *argument) }?;
        let region = region.clone();
        Ok(match argument.failure {
            abi::NONE => Ok(region),
            abi::NO_SUCH_REGION => Err(RemoveFailure::NoSuchRegion(NoSuchRegion { region })),
            abi::REGION_IN_USE => Err(RemoveFailure::RegionInUse(RegionInUse { region })),
            other => return Err(unknown(other)),
        })
    }

    pub fn forget(
        &self,
        layer: &MemoryLayerName,
    ) -> io::Result<Result<MemoryLayerName, ForgetFailure>> {
        let mut argument = abi::Forget::zeroed();
        argument.layer = layer.encode();
        // SAFETY: the argument is the struct this ioctl takes, and lives through the call.
        unsafe { abi::forget(self.0.as_raw_fd(), &mut *argument) }?;
        let layer = layer.clone();
        Ok(match argument.failure {
            abi::NONE => Ok(layer),
            abi::NO_SUCH_LAYER => Err(ForgetFailure::NoSuchLayer(NoSuchLayer { layer })),
            abi::LAYER_IN_USE => Err(ForgetFailure::LayerInUse(LayerInUse { layer })),
            other => return Err(unknown(other)),
        })
    }

    pub fn put_away(
        &self,
        into: Option<&HostFile>,
        keep: Option<Bytes>,
    ) -> Result<Keeping, Error<Unencodable>> {
        let mut argument = abi::PutAway::zeroed();
        if let Some(file) = into {
            argument.into = path(file).map_err(Error::Failed)?;
        }
        argument.keep = keep.map_or(u64::MAX, |keep| keep.0);
        // SAFETY: the argument is the struct this ioctl takes, and lives through the call.
        unsafe { abi::put_away(self.0.as_raw_fd(), &mut *argument) }.map_err(io::Error::from)?;
        Ok(Keeping {
            keeping: (argument.keeping != u64::MAX).then_some(Bytes(argument.keeping)),
            room: Bytes(argument.room),
        })
    }

    pub fn held(&self) -> io::Result<Held> {
        let mut argument = abi::Held::zeroed();
        // SAFETY: the argument is the struct this ioctl takes, and lives through the call.
        unsafe { abi::held(self.0.as_raw_fd(), &mut *argument) }?;
        Ok(Held {
            in_memory: Bytes(argument.in_memory),
            put_away: Bytes(argument.put_away),
            room: Bytes(argument.room),
            layers: argument.layers,
            regions: argument.regions,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keeping {
    pub keeping: Option<Bytes>,
    pub room: Bytes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Held {
    pub in_memory: Bytes,
    pub put_away: Bytes,
    pub room: Bytes,
    pub layers: u64,
    pub regions: u64,
}

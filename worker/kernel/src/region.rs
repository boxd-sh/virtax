use std::io;

use virtax_machine::Bytes;

use crate::abi;
use crate::names::{MemoryLayerName, RegionName, decoded};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Under {
    Provided(MemoryLayerName),
    Shared(MemoryLayerName),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chain {
    pub under: Vec<Under>,
    pub own: MemoryLayerName,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub name: RegionName,
    pub size: Bytes,
    pub chain: Chain,
}

impl Region {
    pub(crate) fn decode(encoded: &abi::Region) -> io::Result<Self> {
        let depth = usize::try_from(encoded.depth).map_err(|_| io::ErrorKind::InvalidData)?;
        let (own, under) = encoded
            .chain
            .get(..depth)
            .and_then(<[abi::Layer]>::split_last)
            .ok_or(io::ErrorKind::InvalidData)?;
        let under = under
            .iter()
            .map(|layer| match layer.is {
                abi::OWN => Err(io::Error::from(io::ErrorKind::InvalidData)),
                abi::PROVIDED => Ok(Under::Provided(MemoryLayerName(decoded(&layer.name)))),
                abi::SHARED => Ok(Under::Shared(MemoryLayerName(decoded(&layer.name)))),
                _ => Err(io::Error::from(io::ErrorKind::InvalidData)),
            })
            .collect::<io::Result<_>>()?;
        Ok(Self {
            name: RegionName(decoded(&encoded.name)),
            size: Bytes(encoded.size),
            chain: Chain {
                under,
                own: MemoryLayerName(decoded(&own.name)),
            },
        })
    }
}

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, PoisonError, RwLock};

use virtax_host_module::{
    Control, Incoming, MemoryLayerName, NoSuchLayer, Outgoing, OutgoingFailure, Pages, Storage,
    before_layers_in_part,
};

use crate::engine::{PageSink, PageSource};

pub trait Module: Send + Sync {
    fn outgoing(&self, layer: &MemoryLayerName) -> io::Result<Box<dyn PageSource>>;
    fn incoming(&self, layer: &MemoryLayerName) -> io::Result<Box<dyn PageSink>>;
    /// How the module holds `layer`. Unsupported for a module that holds no
    /// layer in part (a build before): every layer is brought whole there.
    fn state(&self, layer: &MemoryLayerName) -> io::Result<LayerState> {
        let _ = layer;
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// How the host module holds a layer of memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayerState {
    Whole,
    /// Lacking the pages these layers hold.
    InPart(Vec<MemoryLayerName>),
    Receiving,
    Absent,
}

pub struct HostModule {
    device: PathBuf,
    control: PathBuf,
}

impl HostModule {
    pub fn at(device: PathBuf, control: PathBuf) -> Self {
        Self { device, control }
    }

    fn storage(&self) -> io::Result<Storage> {
        Storage::open_at(&self.device)
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(HostModule::at(
        PathBuf::from(virtax_host_module::STORAGE),
        PathBuf::from(virtax_host_module::CONTROL),
    ))
}

/// A module from before layers held in part answers both of their calls
/// as [`before_layers_in_part`] says: said Unsupported here, so that every
/// layer is brought whole there.
fn unsupported_before_layers_in_part(error: io::Error) -> io::Error {
    match before_layers_in_part(&error) {
        true => io::ErrorKind::Unsupported.into(),
        false => error,
    }
}

fn refused(failure: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, failure.to_string())
}

struct Out {
    layer: Outgoing,
    pages: Vec<Pages>,
}

impl PageSource for Out {
    fn pages(&self) -> Vec<Pages> {
        self.pages.clone()
    }

    fn read(&self, from: u64, into: &mut [u8]) -> io::Result<()> {
        self.layer.read(from, into)
    }
}

struct In {
    layer: RwLock<Option<Incoming>>,
}

impl PageSink for In {
    fn write(&self, from: u64, data: &[u8]) -> io::Result<()> {
        match self
            .layer
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            Some(layer) => layer.write(from, data),
            None => Err(io::Error::other("the layer of memory is finished already")),
        }
    }

    fn finish(&self) -> io::Result<()> {
        let taken = self
            .layer
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        match taken {
            Some(layer) => layer.finish(),
            None => Err(io::Error::other("the layer of memory is finished already")),
        }
    }

    fn finish_covered(&self, covered_by: &[MemoryLayerName]) -> io::Result<()> {
        let taken = self
            .layer
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        match taken {
            Some(layer) => layer
                .finish_covered(covered_by)
                .map_err(unsupported_before_layers_in_part),
            None => Err(io::Error::other("the layer of memory is finished already")),
        }
    }
}

impl Module for HostModule {
    fn outgoing(&self, layer: &MemoryLayerName) -> io::Result<Box<dyn PageSource>> {
        let outgoing = self
            .storage()?
            .outgoing(layer)?
            .map_err(|failure: OutgoingFailure| refused(failure))?;
        let pages = outgoing.pages()?;
        Ok(Box::new(Out {
            layer: outgoing,
            pages,
        }))
    }

    fn incoming(&self, layer: &MemoryLayerName) -> io::Result<Box<dyn PageSink>> {
        let incoming = self
            .storage()?
            .incoming(layer)?
            .map_err(|failure: NoSuchLayer| refused(failure))?;
        Ok(Box::new(In {
            layer: RwLock::new(Some(incoming)),
        }))
    }

    fn state(&self, layer: &MemoryLayerName) -> io::Result<LayerState> {
        let control = Control::open_at(&self.control)?;
        match control
            .state(layer)
            .map_err(unsupported_before_layers_in_part)?
        {
            Ok(virtax_host_module::LayerState::Whole) => Ok(LayerState::Whole),
            Ok(virtax_host_module::LayerState::InPart { covered_by }) => {
                Ok(LayerState::InPart(covered_by))
            }
            Ok(virtax_host_module::LayerState::Receiving) => Ok(LayerState::Receiving),
            Err(NoSuchLayer { .. }) => Ok(LayerState::Absent),
        }
    }
}

#[cfg(feature = "testing")]
#[path = "memory_kept.rs"]
mod kept;
#[cfg(feature = "testing")]
pub use kept::KeptModule;

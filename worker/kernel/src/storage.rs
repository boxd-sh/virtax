use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use virtax_machine::Bytes;

use crate::STORAGE;
use crate::abi::{self, Plain};
use crate::failures::{NoSuchLayer, NotShared, OutgoingFailure, unknown};
use crate::names::MemoryLayerName;
use crate::pages::{Listed, Pages, counted, listed};

pub struct Storage {
    device: PathBuf,
}

impl Storage {
    pub fn open() -> io::Result<Self> {
        Self::open_at(Path::new(STORAGE))
    }

    pub fn open_at(device: &Path) -> io::Result<Self> {
        Self::device(device)?;
        Ok(Self {
            device: device.to_path_buf(),
        })
    }

    fn device(device: &Path) -> io::Result<File> {
        OpenOptions::new().read(true).write(true).open(device)
    }

    fn bind(
        &self,
        layer: &MemoryLayerName,
        how: unsafe fn(i32, *mut abi::Open) -> nix::Result<i32>,
    ) -> io::Result<(File, Box<abi::Open>)> {
        let file = Self::device(&self.device)?;
        let mut argument = abi::Open::zeroed();
        argument.layer = layer.encode();
        // SAFETY: how is one of the storage device's open ioctls, which take this struct; it lives through the call.
        unsafe { how(file.as_raw_fd(), &mut *argument) }?;
        Ok((file, argument))
    }

    pub fn outgoing(
        &self,
        layer: &MemoryLayerName,
    ) -> io::Result<Result<Outgoing, OutgoingFailure>> {
        let (file, argument) = self.bind(layer, abi::outgoing)?;
        let layer = layer.clone();
        Ok(match argument.failure {
            abi::NONE => Ok(Outgoing { file, layer }),
            abi::NO_SUCH_LAYER => Err(OutgoingFailure::NoSuchLayer(NoSuchLayer { layer })),
            abi::NOT_SHARED => Err(OutgoingFailure::NotShared(NotShared { layer })),
            other => return Err(unknown(other)),
        })
    }

    pub fn incoming(&self, layer: &MemoryLayerName) -> io::Result<Result<Incoming, NoSuchLayer>> {
        let (file, argument) = self.bind(layer, abi::incoming)?;
        Ok(match argument.failure {
            abi::NONE => Ok(Incoming {
                file,
                layer: layer.clone(),
                size: Bytes(argument.size),
            }),
            abi::NO_SUCH_LAYER => Err(NoSuchLayer {
                layer: layer.clone(),
            }),
            other => return Err(unknown(other)),
        })
    }
}

pub struct Outgoing {
    file: File,
    layer: MemoryLayerName,
}

impl Outgoing {
    pub fn layer(&self) -> &MemoryLayerName {
        &self.layer
    }

    pub fn pages(&self) -> io::Result<Vec<Pages>> {
        let answer = listed(|runs| {
            let mut argument = abi::Runs {
                runs: runs.as_mut_ptr().addr() as u64,
                capacity: runs.len() as u64,
                count: 0,
            };
            // SAFETY: the argument is the struct this ioctl takes and points at runs, which has room for capacity runs; both live through the call.
            let answer = unsafe { abi::pages(self.file.as_raw_fd(), &raw mut argument) };
            counted(answer, argument.count).map(Ok::<u64, std::convert::Infallible>)
        })?;
        match answer {
            Listed::Runs(runs) => Ok(runs),
        }
    }

    pub fn read(&self, from: u64, into: &mut [u8]) -> io::Result<()> {
        self.file.read_exact_at(into, from)
    }
}

pub struct Incoming {
    file: File,
    layer: MemoryLayerName,
    size: Bytes,
}

impl Incoming {
    pub fn layer(&self) -> &MemoryLayerName {
        &self.layer
    }

    pub fn size(&self) -> u64 {
        self.size.0
    }

    pub fn write(&self, from: u64, data: &[u8]) -> io::Result<()> {
        self.file.write_all_at(data, from)
    }

    pub fn finish(self) -> io::Result<()> {
        // SAFETY: finish takes no argument.
        unsafe { abi::finish(self.file.as_raw_fd()) }?;
        Ok(())
    }
}

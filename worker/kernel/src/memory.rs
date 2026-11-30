use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;

use virtax_machine::Bytes;

use crate::MEMORY;
use crate::abi::{self, Plain};
use crate::failures::{NoSuchMemory, unknown};
use crate::names::MemoryName;

pub struct Memory {
    file: File,
    size: Bytes,
}

impl Memory {
    pub fn take(memory: &MemoryName) -> io::Result<Result<Self, NoSuchMemory>> {
        Self::take_at(Path::new(MEMORY), memory)
    }

    pub fn take_at(device: &Path, memory: &MemoryName) -> io::Result<Result<Self, NoSuchMemory>> {
        let file = OpenOptions::new().read(true).write(true).open(device)?;
        let mut argument = abi::Take::zeroed();
        argument.memory = memory.encode();
        // SAFETY: the argument is the struct this ioctl takes, and lives through the call.
        unsafe { abi::take(file.as_raw_fd(), &mut *argument) }?;
        Ok(match argument.failure {
            abi::NONE => Ok(Self {
                file,
                size: Bytes(argument.size),
            }),
            abi::NO_SUCH_MEMORY => Err(NoSuchMemory {
                memory: memory.clone(),
            }),
            other => return Err(unknown(other)),
        })
    }

    pub fn size(&self) -> Bytes {
        self.size
    }

    pub fn file(&self) -> &File {
        &self.file
    }
}

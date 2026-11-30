use std::io;

use tokio::sync::mpsc::UnboundedSender;
use vm_superio::serial::NoEvents;
use vm_superio::{Serial, Trigger};
use vmm_sys_util::eventfd::EventFd;

use super::bus::Device;

pub struct Raise(pub EventFd);

impl Trigger for Raise {
    type E = io::Error;

    fn trigger(&self) -> io::Result<()> {
        self.0.write(1)
    }
}

pub struct Out(pub UnboundedSender<Vec<u8>>);

impl io::Write for Out {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let _ = self.0.send(bytes.to_vec());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub struct Port(Serial<Raise, NoEvents, Out>);

impl Port {
    pub fn new(interrupt: EventFd, out: UnboundedSender<Vec<u8>>) -> Self {
        Self(Serial::new(Raise(interrupt), Out(out)))
    }

    pub fn type_in(&mut self, bytes: &[u8]) -> usize {
        match self.0.enqueue_raw_bytes(bytes) {
            Ok(taken) => taken,
            Err(error) => {
                tracing::debug!(?error, "the serial port takes no more for now");
                0
            }
        }
    }
}

impl Device for Port {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        if let (Some(byte), Ok(offset)) = (data.first_mut(), u8::try_from(offset)) {
            *byte = self.0.read(offset);
        }
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        if let (Some(byte), Ok(offset)) = (data.first(), u8::try_from(offset))
            && let Err(error) = self.0.write(offset, *byte)
        {
            tracing::debug!(?error, "the serial port refused a write");
        }
    }
}

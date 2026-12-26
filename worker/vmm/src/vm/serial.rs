use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use vm_superio::serial::{NoEvents, SerialState};
use vm_superio::{Serial, Trigger};
use vmm_sys_util::eventfd::EventFd;

use super::bus::Device;
use crate::proto::saved;

pub struct Raise(pub EventFd);

impl Trigger for Raise {
    type E = io::Error;

    fn trigger(&self) -> io::Result<()> {
        self.0.write(1)
    }
}

/// How many writes of the machine's serial output wait for their reader.
pub const WAITING: usize = 1024;

/// The most bytes of serial output forwarded at once.
pub const CHUNK: usize = 4096;

/// How long a reader that keeps falling behind goes before what it missed is
/// said, when it never catches up.
const SAID_AT_LEAST: Duration = Duration::from_secs(1);

/// Where the machine's serial output goes: at most [`WAITING`] writes wait
/// for their reader; what comes past them is dropped and counted.
#[derive(Clone)]
pub struct Output {
    sender: mpsc::Sender<Vec<u8>>,
    dropped: Arc<AtomicU64>,
}

/// What reads the machine's serial output.
pub struct Written {
    receiver: mpsc::Receiver<Vec<u8>>,
    dropped: Arc<AtomicU64>,
    carried: Vec<u8>,
    said: Instant,
}

pub fn output() -> (Output, Written) {
    let (sender, receiver) = mpsc::channel(WAITING);
    let dropped = Arc::new(AtomicU64::new(0));
    (
        Output {
            sender,
            dropped: dropped.clone(),
        },
        Written {
            receiver,
            dropped,
            carried: Vec::new(),
            said: Instant::now(),
        },
    )
}

impl Written {
    /// The next at most [`CHUNK`] bytes of serial output, as many as wait; or
    /// none once every [`Output`] is gone. What was dropped is said in the
    /// log once the reader has caught up, or once a second while it has not.
    pub async fn recv(&mut self) -> Option<Vec<u8>> {
        let bytes = std::mem::take(&mut self.carried);
        let bytes = if bytes.is_empty() {
            self.receiver.recv().await?
        } else {
            bytes
        };
        Some(self.gathered(bytes))
    }

    /// [`Written::recv`], for what reads outside the runtime.
    pub fn blocking_recv(&mut self) -> Option<Vec<u8>> {
        let bytes = std::mem::take(&mut self.carried);
        let bytes = if bytes.is_empty() {
            self.receiver.blocking_recv()?
        } else {
            bytes
        };
        Some(self.gathered(bytes))
    }

    fn gathered(&mut self, mut bytes: Vec<u8>) -> Vec<u8> {
        while bytes.len() < CHUNK {
            let Ok(more) = self.receiver.try_recv() else {
                break;
            };
            bytes.extend_from_slice(&more);
        }
        if bytes.len() > CHUNK {
            self.carried = bytes.split_off(CHUNK);
        }
        let caught_up = self.carried.is_empty() && self.receiver.is_empty();
        if caught_up || self.said.elapsed() >= SAID_AT_LEAST {
            self.say_dropped();
        }
        bytes
    }

    fn say_dropped(&mut self) {
        let dropped = self.dropped.swap(0, Ordering::Relaxed);
        if dropped > 0 {
            tracing::warn!(
                "{dropped} bytes of the machine's serial output were dropped: its reader fell behind"
            );
        }
        self.said = Instant::now();
    }
}

pub struct Out(pub Output);

impl io::Write for Out {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if let Err(mpsc::error::TrySendError::Full(lost)) = self.0.sender.try_send(bytes.to_vec()) {
            self.0
                .dropped
                .fetch_add(lost.len() as u64, Ordering::Relaxed);
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub struct Port(Serial<Raise, NoEvents, Out>);

impl Port {
    pub fn new(interrupt: EventFd, out: Output) -> Self {
        Self(Serial::new(Raise(interrupt), Out(out)))
    }

    pub fn restore(saved: &saved::Serial, interrupt: EventFd, out: Output) -> anyhow::Result<Self> {
        let byte = |value: u32| u8::try_from(value);
        let state = SerialState {
            baud_divisor_low: byte(saved.baud_divisor_low)?,
            baud_divisor_high: byte(saved.baud_divisor_high)?,
            interrupt_enable: byte(saved.interrupt_enable)?,
            interrupt_identification: byte(saved.interrupt_identification)?,
            line_control: byte(saved.line_control)?,
            line_status: byte(saved.line_status)?,
            modem_control: byte(saved.modem_control)?,
            modem_status: byte(saved.modem_status)?,
            scratch: byte(saved.scratch)?,
            in_buffer: saved.in_buffer.clone(),
        };
        let serial = Serial::from_state(&state, Raise(interrupt), NoEvents, Out(out))
            .map_err(|error| anyhow::anyhow!("the serial port cannot be restored: {error:?}"))?;
        Ok(Self(serial))
    }

    pub fn save(&self) -> saved::Serial {
        let state = self.0.state();
        saved::Serial {
            baud_divisor_low: u32::from(state.baud_divisor_low),
            baud_divisor_high: u32::from(state.baud_divisor_high),
            interrupt_enable: u32::from(state.interrupt_enable),
            interrupt_identification: u32::from(state.interrupt_identification),
            line_control: u32::from(state.line_control),
            line_status: u32::from(state.line_status),
            modem_control: u32::from(state.modem_control),
            modem_status: u32::from(state.modem_status),
            scratch: u32::from(state.scratch),
            in_buffer: state.in_buffer,
        }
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

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    #[tokio::test]
    async fn at_most_so_many_writes_wait_and_what_comes_past_them_is_counted() {
        let (output, mut written) = output();
        let mut out = Out(output);
        for _ in 0..1024 + 100 {
            out.write_all(b"ab").expect("a write is taken");
        }
        assert_eq!(written.dropped.load(Ordering::Relaxed), 200);
        let mut read = 0;
        while let Some(bytes) = written.recv().await {
            read += bytes.len();
            if read == 1024 * 2 {
                break;
            }
        }
        assert_eq!(written.dropped.load(Ordering::Relaxed), 0);
        assert!(written.receiver.is_empty());
    }

    #[tokio::test]
    async fn output_is_forwarded_in_chunks_of_at_most_so_many_bytes() {
        let (output, mut written) = output();
        let mut out = Out(output);
        let write = [7u8; 1000];
        for _ in 0..WAITING {
            out.write_all(&write).expect("a write is taken");
        }
        drop(out);
        let mut read = 0;
        while let Some(bytes) = written.recv().await {
            assert!(
                bytes.len() <= CHUNK,
                "{} bytes forwarded at once",
                bytes.len()
            );
            read += bytes.len();
        }
        assert_eq!(read, WAITING * write.len());
    }
}

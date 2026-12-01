use std::io;
use std::time::Duration;

use rustls::server::{Accepted, Acceptor};
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;

const PATIENCE: Duration = Duration::from_secs(10);
const MOST: usize = 64 * 1024;
const CHUNK: usize = 4096;

pub struct Hello {
    pub accepted: Accepted,
    pub seen: Vec<u8>,
}

#[derive(Debug, thiserror::Error)]
pub enum NoHello {
    #[error("the caller sent no hello within {PATIENCE:?}")]
    TimedOut,
    #[error("the caller closed the connection before its hello")]
    Closed,
    #[error("the caller's hello is longer than {MOST} bytes")]
    TooLong,
    #[error("cannot read the caller's hello")]
    Read(#[source] io::Error),
    #[error("the caller did not start TLS")]
    NotTls(#[source] rustls::Error),
}

pub async fn read(stream: &mut TcpStream) -> Result<Hello, NoHello> {
    tokio::time::timeout(PATIENCE, until_hello(stream))
        .await
        .map_err(|_| NoHello::TimedOut)?
}

async fn until_hello(stream: &mut TcpStream) -> Result<Hello, NoHello> {
    let mut acceptor = Acceptor::default();
    let mut seen = Vec::new();
    let mut chunk = [0u8; CHUNK];
    loop {
        let read = stream.read(&mut chunk).await.map_err(NoHello::Read)?;
        if read == 0 {
            return Err(NoHello::Closed);
        }
        seen.extend_from_slice(&chunk[..read]);
        if seen.len() > MOST {
            return Err(NoHello::TooLong);
        }
        let mut fresh = &chunk[..read];
        while !fresh.is_empty() {
            acceptor
                .read_tls(&mut fresh)
                .map_err(|_| NoHello::TooLong)?;
        }
        match acceptor.accept() {
            Ok(Some(accepted)) => return Ok(Hello { accepted, seen }),
            Ok(None) => {}
            Err((error, _)) => return Err(NoHello::NotTls(error)),
        }
    }
}

use std::net::SocketAddr;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

/// HTTP/2's GOAWAY frame type, and the reason a server gives a client it
/// holds to too much (too many pings, too many resets).
const GOAWAY: u8 = 0x7;
const ENHANCE_YOUR_CALM: u32 = 0xb;
const FRAME_HEADER: usize = 9;

/// A TCP front for an HTTP/2 server that, when told, ends every connection
/// as a server does when it holds a client to too much: a GOAWAY with
/// ENHANCE_YOUR_CALM and no stream taken, at the next frame boundary towards
/// the client, then the connection closed. What the server did for streams
/// already asked stays done.
pub struct GoAwayFront {
    at: SocketAddr,
    told: broadcast::Sender<()>,
    task: JoinHandle<()>,
}

impl Drop for GoAwayFront {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl GoAwayFront {
    /// # Errors
    ///
    /// When no port can be bound.
    pub async fn start(upstream: SocketAddr) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let at = listener.local_addr()?;
        let (told, _) = broadcast::channel(4);
        let telling = told.clone();
        let task = tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let _ = client.set_nodelay(true);
                let told = telling.subscribe();
                tokio::spawn(async move {
                    if let Ok(server) = TcpStream::connect(upstream).await {
                        let _ = server.set_nodelay(true);
                        let _ = carry(client, server, told).await;
                    }
                });
            }
        });
        Ok(Self { at, told, task })
    }

    #[must_use]
    pub const fn at(&self) -> SocketAddr {
        self.at
    }

    /// Ends every open connection with a GOAWAY ENHANCE_YOUR_CALM, its debug
    /// data "too_many_pings", as a server does.
    pub fn go_away(&self) {
        let _ = self.told.send(());
    }
}

fn goaway_frame() -> Vec<u8> {
    let debug = b"too_many_pings";
    let length = 8 + debug.len();
    let mut frame = Vec::with_capacity(FRAME_HEADER + length);
    frame.extend_from_slice(&(length as u32).to_be_bytes()[1..]);
    frame.push(GOAWAY);
    frame.push(0);
    frame.extend_from_slice(&0u32.to_be_bytes());
    // The last stream the server takes: none.
    frame.extend_from_slice(&0u32.to_be_bytes());
    frame.extend_from_slice(&ENHANCE_YOUR_CALM.to_be_bytes());
    frame.extend_from_slice(debug);
    frame
}

/// Carries a connection both ways, frame by frame towards the client, until
/// told to end it.
async fn carry(
    client: TcpStream,
    server: TcpStream,
    mut told: broadcast::Receiver<()>,
) -> std::io::Result<()> {
    let (mut client_read, mut client_write) = client.into_split();
    let (mut server_read, mut server_write) = server.into_split();
    let upward = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut client_read, &mut server_write).await;
    });
    let mut held: Vec<u8> = Vec::new();
    let mut read = vec![0; 64 << 10];
    loop {
        tokio::select! {
            got = server_read.read(&mut read) => {
                let got = got?;
                if got == 0 {
                    break;
                }
                held.extend_from_slice(&read[..got]);
                // Whole frames go on; a part of one waits for the rest.
                let mut whole = 0;
                while held.len() >= whole + FRAME_HEADER {
                    let length = usize::from(held[whole]) << 16
                        | usize::from(held[whole + 1]) << 8
                        | usize::from(held[whole + 2]);
                    if held.len() < whole + FRAME_HEADER + length {
                        break;
                    }
                    whole += FRAME_HEADER + length;
                }
                client_write.write_all(&held[..whole]).await?;
                held.drain(..whole);
            }
            _ = told.recv() => {
                client_write.write_all(&goaway_frame()).await?;
                client_write.flush().await?;
                break;
            }
        }
    }
    upward.abort();
    let _ = client_write.shutdown().await;
    Ok(())
}

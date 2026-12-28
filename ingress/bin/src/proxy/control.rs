use std::time::Duration;

use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::Instant;
use virtax_cluster::{Control, raft};

use super::machine::{self, Preface, Unanswered};

pub const API: u16 = 7400;
pub const CONSOLE: u16 = 7480;
const PATIENCE: Duration = Duration::from_secs(2);
const WAIT: Duration = Duration::from_secs(10);
const AGAIN: Duration = Duration::from_millis(250);

#[derive(Clone)]
pub struct Controls {
    all: Vec<Control>,
    leading: watch::Receiver<Option<u64>>,
}

impl Controls {
    pub fn new(all: Vec<Control>, leading: watch::Receiver<Option<u64>>) -> Self {
        Self { all, leading }
    }

    pub fn in_order(&self) -> Vec<&Control> {
        let leader = *self.leading.borrow();
        let (first, rest): (Vec<&Control>, Vec<&Control>) = self
            .all
            .iter()
            .partition(|control| Some(raft::id(&control.name)) == leader);
        first.into_iter().chain(rest).collect()
    }

    pub async fn dial(&self, port: u16) -> Result<TcpStream, Unanswered> {
        let until = Instant::now() + WAIT;
        let mut last = Unanswered::NoControl;
        if self.all.is_empty() {
            return Err(last);
        }
        loop {
            for control in self.in_order() {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(last);
                }
                // The address and the port apart: an IPv6 address, an IPv4
                // address and a host name are each taken as they are written.
                let at = (control.at.to_string(), port);
                match machine::dial_within(at, Preface::Nothing, PATIENCE.min(left)).await {
                    Ok(stream) => return Ok(stream),
                    Err(unanswered) => {
                        tracing::debug!(control = %control.name, port, error = %unanswered, "a control node did not answer");
                        last = unanswered;
                    }
                }
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(last);
            }
            tokio::time::sleep(AGAIN.min(left)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    fn control(name: &str, at: &str) -> Control {
        Control {
            name: name.to_owned().into(),
            at: at.to_owned().into(),
        }
    }

    #[test]
    fn the_leader_comes_first_and_every_control_node_follows() {
        let all = vec![
            control("ctl-0", "10.0.0.1"),
            control("ctl-1", "10.0.0.2"),
            control("ctl-2", "10.0.0.3"),
        ];
        let (leads, leading) = watch::channel(None);
        let controls = Controls::new(all, leading);
        let names = |controls: &Controls| -> Vec<String> {
            controls
                .in_order()
                .iter()
                .map(|control| control.name.to_string())
                .collect()
        };
        assert_eq!(names(&controls), ["ctl-0", "ctl-1", "ctl-2"]);
        leads.send_replace(Some(raft::id(&"ctl-1".to_owned().into())));
        assert_eq!(names(&controls), ["ctl-1", "ctl-0", "ctl-2"]);
        leads.send_replace(None);
        assert_eq!(names(&controls), ["ctl-0", "ctl-1", "ctl-2"]);
    }

    async fn names_itself(at: &str, name: &'static str) {
        let listener = tokio::net::TcpListener::bind((at, API)).await.unwrap();
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut byte = [0u8; 1];
                    while stream.read_exact(&mut byte).await.is_ok() {
                        stream.write_all(name.as_bytes()).await.unwrap();
                    }
                });
            }
        });
    }

    async fn ask(stream: &mut TcpStream) -> String {
        stream.write_all(b"?").await.unwrap();
        let mut name = [0u8; 5];
        stream.read_exact(&mut name).await.unwrap();
        String::from_utf8(name.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn a_new_leader_takes_new_connections_and_cuts_none_that_are_open() {
        names_itself("127.0.91.1", "ctl-0").await;
        names_itself("127.0.91.2", "ctl-1").await;
        let all = vec![
            control("ctl-0", "127.0.91.1"),
            control("ctl-1", "127.0.91.2"),
        ];
        let (leads, leading) = watch::channel(Some(raft::id(&"ctl-1".to_owned().into())));
        let controls = Controls::new(all, leading);
        let mut open = controls.dial(API).await.unwrap();
        assert_eq!(ask(&mut open).await, "ctl-1");
        leads.send_replace(Some(raft::id(&"ctl-0".to_owned().into())));
        let mut new = controls.dial(API).await.unwrap();
        assert_eq!(ask(&mut new).await, "ctl-0");
        assert_eq!(ask(&mut open).await, "ctl-1");
        leads.send_replace(None);
        assert_eq!(ask(&mut open).await, "ctl-1");
        assert_eq!(ask(&mut new).await, "ctl-0");
    }

    /// A control node is reached at its address as the cluster file writes
    /// it, an IPv6 address as an IPv4 one.
    #[tokio::test]
    async fn a_control_node_is_reached_at_an_ipv6_address_as_at_any_other() {
        names_itself("::1", "ctl-6").await;
        names_itself("127.0.91.3", "ctl-4").await;
        for (name, at) in [("ctl-6", "::1"), ("ctl-4", "127.0.91.3")] {
            let controls = Controls::new(vec![control(name, at)], watch::channel(None).1);
            let mut stream = controls
                .dial(API)
                .await
                .unwrap_or_else(|error| panic!("{at}: {error}"));
            assert_eq!(ask(&mut stream).await, name, "{at}");
        }
    }

    #[tokio::test]
    async fn with_no_control_nodes_nothing_is_dialled() {
        let controls = Controls::new(Vec::new(), watch::channel(None).1);
        assert!(matches!(
            controls.dial(API).await,
            Err(Unanswered::NoControl)
        ));
    }
}

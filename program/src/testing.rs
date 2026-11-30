use std::hash::{BuildHasher, RandomState};
use std::net::Ipv4Addr;
use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use tonic::transport::{Channel, Endpoint, Uri};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(50);

pub fn loopback() -> Ipv4Addr {
    let [_, b, c, d, ..] = RandomState::new()
        .hash_one(std::process::id())
        .to_le_bytes();
    Ipv4Addr::new(127, b, c, d.max(1))
}

pub struct Running {
    child: Option<Child>,
}

impl Running {
    pub fn start(program: &str, arguments: &[&str]) -> Self {
        let child = Command::new(program)
            .args(arguments)
            .spawn()
            .unwrap_or_else(|error| panic!("cannot start {program}: {error}"));
        Self { child: Some(child) }
    }

    pub async fn stop(mut self) -> ExitStatus {
        let mut child = self.child.take().expect("the program is running");
        let pid = Pid::from_raw(i32::try_from(child.id()).expect("a pid fits in i32"));
        kill(pid, Signal::SIGTERM).expect("the program takes a signal");
        let started = Instant::now();
        loop {
            if let Some(status) = child.try_wait().expect("the program can be waited for") {
                return status;
            }
            assert!(started.elapsed() < PATIENCE, "the program did not stop");
            tokio::time::sleep(PAUSE).await;
        }
    }

    pub fn exited(&mut self) -> Option<ExitStatus> {
        self.child
            .as_mut()
            .and_then(|child| child.try_wait().expect("the program can be waited for"))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub async fn tcp(running: &mut Running, at: impl std::fmt::Display) -> Channel {
    let endpoint = Endpoint::from_shared(format!("http://{at}")).expect("a valid address");
    patiently(running, || endpoint.connect()).await
}

pub async fn unix(running: &mut Running, at: &Path) -> Channel {
    let at = at.to_owned();
    patiently(running, || {
        let at = at.clone();
        async move {
            Endpoint::from_static("http://localhost")
                .connect_with_connector(tower::service_fn(move |_: Uri| {
                    let at = at.clone();
                    async move {
                        tokio::net::UnixStream::connect(at)
                            .await
                            .map(hyper_util::rt::TokioIo::new)
                    }
                }))
                .await
        }
    })
    .await
}

async fn patiently<F, T, E>(running: &mut Running, mut connect: impl FnMut() -> F) -> T
where
    F: Future<Output = Result<T, E>>,
{
    let started = Instant::now();
    loop {
        if let Ok(connected) = connect().await {
            return connected;
        }
        if let Some(status) = running.exited() {
            panic!("the program exited before it listened: {status}");
        }
        assert!(started.elapsed() < PATIENCE, "the program never listened");
        tokio::time::sleep(PAUSE).await;
    }
}

pub fn unimplemented<T: std::fmt::Debug>(answer: Result<T, tonic::Status>) {
    match answer {
        Err(status) => assert_eq!(status.code(), tonic::Code::Unimplemented, "{status:?}"),
        Ok(answer) => panic!("expected UNIMPLEMENTED, got {answer:?}"),
    }
}

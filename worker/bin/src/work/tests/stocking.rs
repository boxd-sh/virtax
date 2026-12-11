use super::*;

/// Vmms that take `delay` to start listening.
struct SlowVmms {
    inner: Arc<FakeProcesses>,
    delay: Duration,
}

impl crate::vmm::Processes for SlowVmms {
    fn spawn(&self, socket: &Path) -> anyhow::Result<()> {
        let (inner, socket, delay) = (self.inner.clone(), socket.to_owned(), self.delay);
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let _ = inner.spawn(&socket);
        });
        Ok(())
    }

    async fn end(&self, socket: &Path, within: Duration) -> anyhow::Result<()> {
        self.inner.end(socket, within).await
    }

    fn make_tap(&self, tap: &str) -> anyhow::Result<()> {
        self.inner.make_tap(tap)
    }

    fn remove_tap(&self, tap: &str) {
        self.inner.remove_tap(tap);
    }
}

#[tokio::test]
async fn a_worker_answers_another_while_its_spare_vmms_are_still_starting() {
    crate::probe_log();
    let directory = tempfile::tempdir().unwrap();
    let local = Arc::new(
        Local::open(
            "worker-1".into(),
            directory.path().join("record.json"),
            || State::new(64 * MIB, Vec::new()),
        )
        .unwrap(),
    );
    let processes = Arc::new(SlowVmms {
        inner: Arc::new(FakeProcesses::default()),
        delay: Duration::from_secs(2),
    });
    let stop = CancellationToken::new();
    let (peers, asked) = crate::peers::peers();
    let worker = Worker::new(Parts {
        cluster: local.clone(),
        link: Link::open(directory.path().join("link.sock"), local.clone()),
        memory: Arc::new(FakeMemory::default()),
        processes,
        paths: Paths {
            vmm: "virtax-vmm".into(),
            vmms: directory.path().join("vmm"),
            blocks: directory.path().join("blocks.sock"),
            held: directory.path().join("held.json"),
            taps: "vx".into(),
        },
        spare: 3,
        sockets: Sockets::default(),
        maker: None,
        network: None,
        nets: nets(),
    })
    .unwrap()
    .answering(asked);
    let working = tokio::spawn(worker.work(stop.clone()));
    tokio::time::sleep(Duration::from_millis(300)).await;

    use crate::proto::workers_server::Workers;
    let asked_at = std::time::Instant::now();
    peers
        .forget(tonic::Request::new(crate::proto::ForgetRequest {
            attempt: String::new(),
            machine: "m".into(),
            from: "worker-0".into(),
        }))
        .await
        .expect("a move that was never expected is forgotten at once");
    let took = asked_at.elapsed();
    assert!(
        took < Duration::from_millis(1500),
        "another worker is answered while three spare vmms, each two seconds from listening, are started: it took {took:?}"
    );

    stop.cancel();
    working.await.unwrap().unwrap();
}

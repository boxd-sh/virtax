//! The zonal client reaches the stand-in over TLS, as it reaches Google:
//! HTTP/2 chosen by ALPN on rustls, the endpoint's name checked. And a
//! bucket pool on it, as a worker has one: a tail grown by appends, slots and
//! memory put again, a place an earlier life left written over held.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use virtax_bucket::zonal::{Config, NoToken, Settings, Zonal};
use virtax_bucket::{
    BucketPool, Condition, HEADER, Holding, Objects, PIECE, Read, Shape, Tried, Wire,
};
use virtax_bucket_harness::certified;
use virtax_bucket_store::zonal::Zonal as StandIn;

fn wait<T: Send + 'static>(ask: impl FnOnce(Box<dyn FnOnce(T) + Send>)) -> T {
    let (sent, came) = mpsc::channel();
    ask(Box::new(move |answer| {
        let _ = sent.send(answer);
    }));
    came.recv_timeout(Duration::from_secs(30))
        .expect("answered")
}

/// From a plain thread, over TLS that offers HTTP/2 alone: a listing, a
/// HEAD and a read of the bucket, answered.
#[test]
fn the_client_reaches_the_bucket_over_tls_with_http2() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime");
    let made = certified().expect("a certificate");
    let mut server = (*made.server).clone();
    server.alpn_protocols = vec![b"h2".to_vec()];
    let acceptor = TlsAcceptor::from(Arc::new(server));
    let at = runtime.block_on(async {
        let (plain, task) = StandIn::new().serve().await.expect("served");
        std::mem::forget(task);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bound");
        let at = listener.local_addr().expect("an address");
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let _ = tcp.set_nodelay(true);
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    assert_eq!(
                        tls.get_ref().1.alpn_protocol(),
                        Some(&b"h2"[..]),
                        "HTTP/2 by ALPN"
                    );
                    if let Ok(mut to) = TcpStream::connect(plain).await {
                        let _ = to.set_nodelay(true);
                        let _ = tokio::io::copy_bidirectional(&mut tls, &mut to).await;
                    }
                });
            }
        });
        at
    });
    let zonal = Zonal::start(
        Config {
            bucket: String::from("bucket"),
            host: String::from("127.0.0.1"),
            port: at.port(),
            address: Some(at),
            wire: Wire::Tls(made.client),
            bearer: Arc::new(NoToken),
            settings: Settings::default(),
        },
        NonZeroUsize::MIN,
    )
    .expect("started");
    let soon = || Instant::now() + Duration::from_secs(10);
    assert_eq!(wait(|done| zonal.list("p/", soon(), done)), Ok(Vec::new()));
    assert_eq!(wait(|done| zonal.head("p/a", soon(), done)), Ok(None));
    let (_, found) = wait(|done| zonal.read("p/a", 0, vec![0; 16], soon(), done)).expect("read");
    assert_eq!(found, Read::Absent);
}

const SEGMENT: u64 = 4 * PIECE;

/// A zonal stand-in served plain, on a runtime of the test's.
struct Served {
    stand_in: StandIn,
    at: std::net::SocketAddr,
    _runtime: tokio::runtime::Runtime,
}

fn served() -> Served {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime");
    let stand_in = StandIn::new();
    // As from outside the bucket's zone: every new stream redirected once.
    stand_in.switch(|switches| switches.redirect = true);
    let at = runtime.block_on(async {
        let (at, task) = stand_in.serve().await.expect("served");
        std::mem::forget(task);
        at
    });
    Served {
        stand_in,
        at,
        _runtime: runtime,
    }
}

impl Served {
    /// A client of its own, as each worker has.
    fn client(&self) -> Arc<dyn Objects> {
        Arc::new(
            Zonal::start(
                Config {
                    bucket: String::from("bucket"),
                    host: String::from("127.0.0.1"),
                    port: self.at.port(),
                    address: Some(self.at),
                    wire: Wire::Plain,
                    bearer: Arc::new(NoToken),
                    settings: Settings::default(),
                },
                NonZeroUsize::MIN,
            )
            .expect("started"),
        )
    }

    fn pool(&self) -> BucketPool {
        let mut settings = virtax_bucket::Settings::new("p", 4 * SEGMENT, SEGMENT);
        settings.patience = Duration::from_secs(5);
        let pool = BucketPool::new(self.client(), settings);
        pool.held_by(Arc::new(|_| Holding::Holds));
        pool
    }

    fn count(&self, key: &str, what: &str) -> usize {
        self.stand_in
            .landings()
            .iter()
            .filter(|landing| landing.key == key && landing.what == what)
            .count()
    }

    fn body(&self, key: &str) -> Vec<u8> {
        self.stand_in.object(key).expect("the object").data[HEADER..].to_vec()
    }

    fn clean(&self) {
        assert_eq!(self.stand_in.violations(), Vec::<String>::new());
    }
}

fn pattern(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|at| seed.wrapping_add((at / 7) as u8))
        .collect()
}

/// A pool on the zonal bucket: its layout marked, a log tail written and
/// grown by appends on the stream its create left open, read back here and
/// by another worker's pool; no piece put whole twice.
#[test]
fn a_pool_on_the_zonal_bucket_grows_its_tail_by_appends_and_is_read_elsewhere() {
    let served = served();
    assert!(virtax_bucket::layout(served.client().as_ref(), "p").is_ok());
    let pool = served.pool();
    pool.fresh(0, SEGMENT);
    pool.shaped(0, SEGMENT, Shape::Grows);
    let mut written = Vec::new();
    for seed in 1..=4 {
        let more = pattern(seed, 64 << 10);
        pool.write(written.len() as u64, &more).expect("written");
        pool.flush().expect("put");
        written.extend_from_slice(&more);
    }
    let key = "p/00000000/00";
    assert_eq!(served.count(key, "create"), 1);
    assert_eq!(served.count(key, "open"), 0, "the create's stream kept");
    assert!(served.body(key) == written);
    let mut read = vec![0; written.len()];
    pool.read(0, &mut read).expect("read here");
    assert!(read == written);
    let other = served.pool();
    let mut read = vec![0; written.len()];
    other.read(0, &mut read).expect("read elsewhere");
    assert!(read == written);
    served.clean();
}

/// A checkpoint slot is put again in place and a memory piece by scratch and
/// move, through the pool; a move cut, done or not, is settled; no scratch is
/// left.
#[test]
fn slots_and_whole_pieces_are_put_again_through_the_pool() {
    let served = served();
    let pool = served.pool();
    pool.fresh(0, 2 * SEGMENT);
    pool.shaped(0, SEGMENT, Shape::Slot);
    pool.shaped(SEGMENT, SEGMENT, Shape::Whole);
    for (round, cut) in [(1, None), (2, Some(true)), (3, Some(false))] {
        served.stand_in.switch(|switches| switches.move_cut = cut);
        pool.write(0, &pattern(round, 8192)).expect("slot written");
        pool.write(SEGMENT, &pattern(round + 10, 8192))
            .expect("memory written");
        pool.flush().expect("put");
        assert!(served.body("p/00000000/00")[..8192] == pattern(round, 8192));
        assert!(served.body("p/00000001/00")[..8192] == pattern(round + 10, 8192));
    }
    assert_eq!(served.count("p/00000000/00", "move"), 0, "a slot in place");
    assert_eq!(served.count("p/00000001/00", "move"), 2, "memory moved");
    assert_eq!(
        served.stand_in.keys(),
        vec![String::from("p/00000000/00"), String::from("p/00000001/00")]
    );
    served.clean();
}

/// A fresh place where an earlier life left its piece: the first put is
/// refused, the record says this worker holds it, and the put asked again
/// as held writes over it by scratch and move; the tail then grows by
/// appends.
#[test]
fn a_place_an_earlier_life_left_is_written_over_held_through_the_pool() {
    let served = served();
    let earlier = served.client();
    let key = "p/00000000/00";
    let mut life = vec![0; HEADER];
    life.extend_from_slice(&pattern(9, 1 << 20));
    let (sent, came) = mpsc::channel();
    earlier.write(
        key,
        bytes::Bytes::from(life),
        Condition::IfAbsent,
        Tried::First,
        Shape::Grows,
        Instant::now() + Duration::from_secs(10),
        Box::new(move |written| {
            let _ = sent.send(written);
        }),
    );
    came.recv().expect("answered").expect("an earlier life");
    let pool = served.pool();
    pool.fresh(0, SEGMENT);
    pool.shaped(0, SEGMENT, Shape::Grows);
    pool.write(0, &pattern(1, 8192)).expect("written");
    pool.flush().expect("put over it, held");
    pool.write(8192, &pattern(2, 8192)).expect("written");
    pool.flush().expect("appended");
    assert!(served.body(key)[..16384] == [pattern(1, 8192), pattern(2, 8192)].concat());
    assert_eq!(served.count(key, "move"), 1, "written over once, by a move");
    served.clean();
}

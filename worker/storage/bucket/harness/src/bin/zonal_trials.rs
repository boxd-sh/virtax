//! The questions a zonal bucket of Google Cloud Storage answers that its
//! stand-in can only guess, asked through the zonal client's connection:
//! one line per answer on standard output, after a monotonic time.
//!
//! `bucket-zonal-trials BUCKET PREFIX [q0 q1 q2 q3 q4 q5 q6 q7]` asks the bucket
//! (its name alone), making everything under PREFIX and deleting it all at
//! the end. It reads:
//! - `VIRTAX_ZONAL_TOKEN`: the bearer token, required, never written
//!   anywhere; `metadata` takes the VM's own from its metadata server and
//!   keeps it fresh, as Q7's hours need;
//! - `VIRTAX_ZONAL_ENDPOINT`: `host:port`, `storage.googleapis.com:443` if
//!   not set, by TLS;
//! - `VIRTAX_ZONAL_MOVING`: how many seconds Q2's loops run, 60 if not set;
//! - `VIRTAX_ZONAL_HELD`: how many objects Q7 holds unfinalized, 500 if not
//!   set;
//! - `VIRTAX_ZONAL_HOLDING`: for how many seconds, 10800 (three hours) if
//!   not set.
//!
//! `bucket-zonal-trials dry [q0 …]` asks the zonal stand-in instead, on the
//! loopback, with a token it requires, every new stream redirected once as
//! from outside the bucket's zone, Q2 for 3 s, and Q7 holding 20 objects
//! for 2 s.

use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use virtax_bucket::zonal::{Config, FixedToken, NoToken, Settings, Zonal, channel};
use virtax_bucket::{GOOGLE_METADATA, MetadataToken, Wire};
use virtax_bucket_harness::zonal_trials::{Asker, Log, QUESTIONS, Trials, run};

const TOKEN: &str = "VIRTAX_ZONAL_TOKEN";
const DRY_TOKEN: &str = "dry-run-token";

fn tls() -> Result<Arc<rustls::ClientConfig>, String> {
    use rustls_platform_verifier::BuilderVerifierExt as _;
    Ok(Arc::new(
        rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|error| format!("TLS cannot be set up: {error}"))?
        .with_platform_verifier()
        .map_err(|error| format!("the host's certificates cannot be used: {error}"))?
        .with_no_client_auth(),
    ))
}

fn main() {
    if let Err(error) = trials() {
        eprintln!("bucket-zonal-trials: {error}");
        std::process::exit(1);
    }
}

fn trials() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("no runtime: {error}"))?;
    let dry = args.first().is_some_and(|first| first == "dry");
    let (bucket, prefix, rest, token, moving, held, holding) = match dry {
        true => (
            String::from("bucket"),
            String::from("trials"),
            &args[1..],
            DRY_TOKEN.to_owned(),
            Duration::from_secs(3),
            20,
            Duration::from_secs(2),
        ),
        false => {
            let [bucket, prefix, rest @ ..] = args.as_slice() else {
                return Err(String::from(
                    "usage: bucket-zonal-trials BUCKET PREFIX [q0 q1 q2 q3 q4 q5 q6 q7] | dry [q0 …]",
                ));
            };
            let token = std::env::var(TOKEN)
                .map_err(|_| format!("{TOKEN} is not set: the bearer token comes only from it"))?;
            let moving = std::env::var("VIRTAX_ZONAL_MOVING")
                .ok()
                .map(|seconds| {
                    seconds
                        .parse::<u64>()
                        .map_err(|_| String::from("VIRTAX_ZONAL_MOVING is not a count of seconds"))
                })
                .transpose()?
                .map_or(Duration::from_secs(60), Duration::from_secs);
            let held = counted("VIRTAX_ZONAL_HELD")?.map_or(500, |held| held as usize);
            let holding = counted("VIRTAX_ZONAL_HOLDING")?
                .map_or(Duration::from_secs(3 * 60 * 60), Duration::from_secs);
            (
                bucket.clone(),
                prefix.clone(),
                rest,
                token,
                moving,
                held,
                holding,
            )
        }
    };
    let questions: Vec<String> = match rest.is_empty() {
        true => QUESTIONS.iter().map(|q| (*q).to_owned()).collect(),
        false => rest.to_vec(),
    };
    if let Some(unknown) = questions.iter().find(|q| !QUESTIONS.contains(&q.as_str())) {
        return Err(format!("no question {unknown:?}: they are {QUESTIONS:?}"));
    }
    // The stand-in, when dry, served on this runtime and requiring the token.
    let stand_in = virtax_bucket_store::zonal::Zonal::new();
    let (host, port, address, wire) = match dry {
        true => {
            // As from outside the bucket's zone: every new stream redirected.
            stand_in.switch(|switches| {
                switches.token = Some(DRY_TOKEN.to_owned());
                switches.redirect = true;
            });
            let at = runtime
                .block_on(stand_in.serve())
                .map_err(|error| format!("the stand-in would not serve: {error}"))?
                .0;
            (String::from("127.0.0.1"), at.port(), Some(at), Wire::Plain)
        }
        false => {
            let endpoint = std::env::var("VIRTAX_ZONAL_ENDPOINT")
                .unwrap_or_else(|_| String::from("storage.googleapis.com:443"));
            let (host, port) = endpoint
                .rsplit_once(':')
                .and_then(|(host, port)| Some((host.to_owned(), port.parse().ok()?)))
                .ok_or_else(|| format!("VIRTAX_ZONAL_ENDPOINT {endpoint:?} is not host:port"))?;
            (host, port, None::<SocketAddr>, Wire::Tls(tls()?))
        }
    };
    let config = |bearer: Arc<dyn virtax_bucket::zonal::Bearer>| Config {
        bucket: bucket.clone(),
        host: host.clone(),
        port,
        address,
        wire: wire.clone(),
        bearer,
        settings: Settings::default(),
    };
    // The VM's own token, kept fresh, where asked for: the only token then.
    let fresh: Option<Arc<dyn virtax_bucket::zonal::Bearer>> = match token.as_str() {
        "metadata" if !dry => Some(
            MetadataToken::start(GOOGLE_METADATA)
                .map_err(|error| format!("the VM's token: {error}"))?,
        ),
        _ => None,
    };
    let bearer: Arc<dyn virtax_bucket::zonal::Bearer> = match &fresh {
        Some(fresh) => Arc::clone(fresh),
        None => Arc::new(FixedToken(token.clone())),
    };
    let zonal = Arc::new(
        Zonal::start(config(bearer), NonZeroUsize::MIN)
            .map_err(|error| format!("the client would not start: {error}"))?,
    );
    let channel = {
        let _entered = runtime.enter();
        channel(&config(Arc::new(NoToken))).map_err(|error| format!("no connection: {error}"))?
    };
    let trials = Arc::new(Trials {
        bucket,
        prefix,
        token: fresh.is_none().then_some(token),
        bearer: fresh,
        moving,
        held,
        holding,
        questions,
    });
    let log = Arc::new(Log::new(Box::new(std::io::stdout())));
    let asker = Arc::new(Asker::new(channel, &trials, log)?);
    let left = runtime.block_on(run(asker, zonal, trials));
    match left.is_empty() {
        true => Ok(()),
        false => Err(format!("{} keys left under the prefix", left.len())),
    }
}

/// A count from the environment variable `name`, if set.
fn counted(name: &str) -> Result<Option<u64>, String> {
    std::env::var(name)
        .ok()
        .map(|count| {
            count
                .parse::<u64>()
                .map_err(|_| format!("{name} is not a count"))
        })
        .transpose()
}

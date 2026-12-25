//! Measures, run by hand: `cargo test --release -p virtax-ingress --test
//! gateways bench -- --ignored --nocapture`. The machine is the ingress's
//! fake one, a directory on this machine's own disk. The client sets
//! TCP_NODELAY, as OpenSSH does for a session: without it the key exchange
//! waits on the client's own delayed acknowledgements, some 40 ms.

use std::time::Instant;

use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measure, run by hand"]
async fn bench_a_sessions_setup_and_an_sftp_fetch() {
    let gateways = Gateways::start().await;
    let mut took = Vec::new();
    let mut phases = Vec::new();
    for _ in 0..55 {
        let started = Instant::now();
        let (client, _heard) = Client::new(gateways.host.public_key().clone());
        let config = client::Config {
            nodelay: true,
            ..Default::default()
        };
        let mut handle = client::connect(
            Arc::new(config),
            SocketAddr::new(gateways.address, gateways.open),
            client,
        )
        .await
        .unwrap();
        let connected = started.elapsed();
        let signed = handle
            .authenticate_publickey(
                "anyone",
                PrivateKeyWithHashAlg::new(Arc::new(gateways.known.clone()), None),
            )
            .await
            .unwrap();
        assert!(signed.success());
        let signed_in = started.elapsed();
        let channel = handle.channel_open_session().await.unwrap();
        took.push(started.elapsed());
        phases.push((
            connected,
            signed_in - connected,
            started.elapsed() - signed_in,
        ));
        drop(channel);
        drop(handle);
    }
    let mut took = took.split_off(5);
    took.sort();
    let setup = took[took.len() / 2];
    let mut phases = phases.split_off(5);
    phases.sort();
    let (connected, signed_in, opened) = phases[phases.len() / 2];
    println!("BENCH gateway connect={connected:?} sign_in={signed_in:?} open={opened:?}");

    const BYTES: usize = 256 << 20;
    std::fs::write(gateways.root.join("big"), vec![3u8; BYTES]).unwrap();
    let (handle, _heard) = gateways
        .sign_in(gateways.open, "anyone", &gateways.known)
        .await
        .unwrap();
    let mut rates = Vec::new();
    for _ in 0..3 {
        let channel = handle.channel_open_session().await.unwrap();
        channel.request_subsystem(true, "sftp").await.unwrap();
        let sftp = russh_sftp::client::SftpSession::new(channel.into_stream())
            .await
            .unwrap();
        let started = Instant::now();
        let mut file = sftp.open("/big").await.unwrap();
        let mut read = Vec::with_capacity(BYTES);
        file.read_to_end(&mut read).await.unwrap();
        assert_eq!(read.len(), BYTES);
        rates.push(BYTES as f64 / started.elapsed().as_secs_f64() / f64::from(1 << 20));
    }
    rates.sort_by(f64::total_cmp);
    println!(
        "BENCH gateway setup={setup:?} sftp={:.0}MiB/s ({:.0}-{:.0})",
        rates[1], rates[0], rates[2]
    );
    drop(handle);
    gateways.stop().await;
}

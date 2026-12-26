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

/// The ingress's peak resident memory since the peak was last reset, in
/// MiB: its fake machine's with it, which is in the same process.
fn peak_resident(ingress: u32) -> f64 {
    let status = std::fs::read_to_string(format!("/proc/{ingress}/status")).unwrap();
    let kib: f64 = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|rest| rest.trim().trim_end_matches("kB").trim().parse().ok())
        .unwrap();
    kib / 1024.0
}

fn reset_peak(ingress: u32) {
    std::fs::write(format!("/proc/{ingress}/clear_refs"), "5").unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measure, run by hand"]
async fn bench_an_sftp_put() {
    const BYTES: usize = 256 << 20;
    const PIECE: usize = 1 << 20;
    let gateways = Gateways::start().await;
    let (handle, _heard) = gateways
        .sign_in(gateways.open, "anyone", &gateways.known)
        .await
        .unwrap();
    let ingress = gateways.running.id().unwrap();
    let piece = vec![5u8; PIECE];
    let mut rates = Vec::new();
    let mut peaks = Vec::new();
    for round in 0..3 {
        let channel = handle.channel_open_session().await.unwrap();
        channel.request_subsystem(true, "sftp").await.unwrap();
        let sftp = russh_sftp::client::SftpSession::new(channel.into_stream())
            .await
            .unwrap();
        let path = format!("/put{round}");
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        reset_peak(ingress);
        let before = peak_resident(ingress);
        let started = Instant::now();
        let mut file = sftp.create(path.as_str()).await.unwrap();
        for _ in 0..(BYTES / PIECE) {
            file.write_all(&piece).await.unwrap();
        }
        file.shutdown().await.unwrap();
        drop(file);
        rates.push(BYTES as f64 / started.elapsed().as_secs_f64() / f64::from(1 << 20));
        peaks.push(peak_resident(ingress) - before);
        assert_eq!(
            std::fs::metadata(gateways.root.join(&path[1..]))
                .unwrap()
                .len(),
            BYTES as u64
        );
    }
    rates.sort_by(f64::total_cmp);
    peaks.sort_by(f64::total_cmp);
    println!(
        "BENCH gateway sftp-put={:.0}MiB/s ({:.0}-{:.0}) peak-rise={:.0}MiB ({:.0}-{:.0})",
        rates[1], rates[0], rates[2], peaks[1], peaks[0], peaks[2]
    );
    drop(handle);
    gateways.stop().await;
}

/// A directory of so many names listed through sftp: the time to its last
/// name and the rise of the ingress's peak memory, for each size.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measure, run by hand"]
async fn bench_an_sftp_listing() {
    let gateways = Gateways::start().await;
    let ingress = gateways.running.id().unwrap();
    let (handle, _heard) = gateways
        .sign_in(gateways.open, "anyone", &gateways.known)
        .await
        .unwrap();
    for names in [1_000u32, 100_000, 1_000_000] {
        let directory = gateways.root.join(format!("d{names}"));
        std::fs::create_dir(&directory).unwrap();
        for n in 0..names {
            std::fs::File::create(directory.join(format!("file-{n:07}"))).unwrap();
        }
        let channel = handle.channel_open_session().await.unwrap();
        channel.request_subsystem(true, "sftp").await.unwrap();
        let sftp = russh_sftp::client::SftpSession::new(channel.into_stream())
            .await
            .unwrap();
        sftp.set_timeout(3600);
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        reset_peak(ingress);
        let before = peak_resident(ingress);
        let started = Instant::now();
        let listing = sftp.read_dir(format!("/d{names}")).await.unwrap();
        let took = started.elapsed();
        assert_eq!(listing.count(), names as usize);
        println!(
            "BENCH gateway sftp-listing names={names} took={took:?} peak-rise={:.0}MiB",
            peak_resident(ingress) - before
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }
    drop(handle);
    gateways.stop().await;
}

/// A keystroke's echo: a line sent to a command through a gateway (`cat`,
/// which init runs under /bin/sh -c) and read back, one at a time, as the
/// echo of what a person types comes back to them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measure, run by hand"]
async fn bench_a_keystrokes_echo() {
    let gateways = Gateways::start().await;
    let (handle, _heard) = gateways
        .sign_in(gateways.open, "anyone", &gateways.known)
        .await
        .unwrap();
    let mut channel = handle.channel_open_session().await.unwrap();
    channel.exec(true, "cat").await.unwrap();
    let mut took = Vec::new();
    for _ in 0..220 {
        let started = Instant::now();
        channel.data(&b"x\n"[..]).await.unwrap();
        loop {
            match channel.wait().await {
                Some(ChannelMsg::Data { data }) if data.contains(&b'\n') => break,
                Some(_) => {}
                None => panic!("the command ended"),
            }
        }
        took.push(started.elapsed());
    }
    let mut took = took.split_off(20);
    took.sort();
    println!(
        "BENCH gateway echo median={:?} p90={:?}",
        took[took.len() / 2],
        took[took.len() * 9 / 10]
    );
    drop(channel);
    drop(handle);
    gateways.stop().await;
}

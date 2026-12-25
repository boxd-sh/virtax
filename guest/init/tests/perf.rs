mod common;

use common::{assets, start};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use virtax_init_proto::init::init_client::InitClient;
use virtax_init_proto::init::{ExecRequest, Written, written};

/// Measurement only: an exec's start to its first byte, `echo x`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement"]
async fn measure_an_exec_to_its_first_byte() {
    let assets = assets();
    let (running, channel) = start(&assets).await;
    let mut took = Vec::new();
    for round in 0..401 {
        let (send, receive) = mpsc::channel(4);
        send.send(ExecRequest {
            command: vec!["echo".to_owned(), "x".to_owned()],
            user: Some(nix::unistd::getuid().to_string()),
            ..ExecRequest::default()
        })
        .await
        .unwrap();
        let started = std::time::Instant::now();
        let mut answers = InitClient::new(channel.clone())
            .exec(ReceiverStream::new(receive))
            .await
            .unwrap()
            .into_inner();
        loop {
            match answers.message().await.unwrap() {
                Some(Written {
                    written: Some(written::Written::Output(_)),
                }) => break,
                Some(_) => {}
                None => panic!("no output"),
            }
        }
        if round > 0 {
            took.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        while answers.message().await.ok().flatten().is_some() {}
    }
    took.sort_by(f64::total_cmp);
    println!(
        "MEASURED an exec to its first byte: median {:.3} ms (p10 {:.3}, p90 {:.3}; {} runs)",
        took[took.len() / 2],
        took[took.len() / 10],
        took[took.len() * 9 / 10],
        took.len()
    );
    assert!(running.stop().await.success());
}

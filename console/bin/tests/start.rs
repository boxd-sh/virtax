use std::net::SocketAddr;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use virtax_program::testing::{Running, loopback};

async fn get(running: &mut Running, at: SocketAddr, method: &str, path: &str) -> String {
    let started = Instant::now();
    let mut stream = loop {
        match TcpStream::connect(at).await {
            Ok(stream) => break stream,
            Err(_) => {
                assert_eq!(
                    running.exited(),
                    None,
                    "the console exited before it listened"
                );
                assert!(
                    started.elapsed() < Duration::from_secs(20),
                    "the console never listened"
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    };
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: console\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("the console takes the request");
    let mut answer = String::new();
    stream
        .read_to_string(&mut answer)
        .await
        .expect("the console answers");
    answer
}

#[tokio::test]
async fn starts_answers_and_stops() {
    let at = SocketAddr::new(loopback().into(), 7480);
    let mut running = Running::start(
        env!("CARGO_BIN_EXE_virtax-console"),
        &["--listen", &at.to_string(), "--control", "127.0.0.1"],
    );

    let asked = get(&mut running, at, "POST", "/console/anything").await;
    assert!(asked.starts_with("HTTP/1.1 404"), "{asked}");

    let page = get(&mut running, at, "GET", "/").await;
    if cfg!(debug_assertions) {
        assert!(page.starts_with("HTTP/1.1 404"), "{page}");
    } else {
        assert!(page.starts_with("HTTP/1.1 200"), "{page}");
        assert!(page.contains("<div id=\"root\"></div>"), "{page}");
    }

    assert!(running.stop().await.success());
}

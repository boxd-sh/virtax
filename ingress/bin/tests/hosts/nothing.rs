use super::*;

/// A host written with no target, as the cluster leaves one whose machine
/// was removed.
fn pointing_at_nothing(id: &str, hostname: &str, mode: &str) -> String {
    format!(
        r#"
        [[hosts]]
        id = "{id}"
        hostname = "{hostname}"
        mode = "{mode}"
        certificate = "c1"
        "#
    )
}

#[tokio::test]
async fn a_host_whose_machine_was_removed_keeps_its_name_and_answers_as_for_a_machine_that_does_not()
 {
    let at = address(41);
    let made = certificate(&["*.example.test"]);
    let state = [
        pointing_at_nothing("n", "nothing.example.test", "http"),
        pointing_at_nothing("t", "nothing-tls.example.test", "tls"),
        certificate_entry(&made),
    ]
    .concat();
    let ingress = Ingress::start(at, &state).await;
    let mut send = http(tls(at, "nothing.example.test", &[]).await.unwrap()).await;
    let (status, body) = get(&mut send, "nothing.example.test", "/").await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(body, "the machine does not answer\n");
    refused(tls(at, "nothing-tls.example.test", &[]).await).await;
    ingress.stop().await;
}

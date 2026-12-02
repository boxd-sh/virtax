use super::*;

#[test]
fn only_a_change_that_was_never_proposed_is_no_leader() {
    assert!(never_proposed(&NotProposed::NoLeader.status()));
    assert!(!never_proposed(
        &NotProposed::Unknown(String::from("the connection broke")).status()
    ));
    assert!(
        !never_proposed(&Status::unavailable("no control node is leading right now")),
        "an answer that does not say so is not taken to mean nothing was proposed"
    );
    assert!(!never_proposed(&Status::deadline_exceeded("timed out")));
}

#[tokio::test]
async fn a_control_node_that_cannot_be_reached_never_took_the_change() {
    let channel = tonic::transport::Endpoint::from_shared(String::from("http://127.0.0.1:1"))
        .unwrap()
        .connect_lazy();
    let refused = NodesClient::new(channel)
        .propose(ProposeRequest {
            from: String::from("ctl-1"),
            change: None,
            trace: None,
        })
        .await
        .unwrap_err();
    assert!(never_proposed(&refused), "{refused:?}");
}

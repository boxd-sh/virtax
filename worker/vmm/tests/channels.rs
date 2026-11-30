use virtax_program::testing::{Running, unimplemented, unix};
use virtax_vmm::vmm_client::VmmClient;
use virtax_vmm::*;

#[tokio::test]
async fn starts_answers_every_order_unimplemented_and_stops() {
    let directory = tempfile::tempdir().unwrap();
    let orders = directory.path().join("vmm.sock");
    let blocks = directory.path().join("blocks.sock");
    let mut running = Running::start(
        env!("CARGO_BIN_EXE_virtax-vmm"),
        &[
            "--orders",
            orders.to_str().unwrap(),
            "--blocks",
            blocks.to_str().unwrap(),
        ],
    );

    let mut vmm = VmmClient::new(unix(&mut running, &orders).await);
    unimplemented(vmm.holding(HoldingRequest::default()).await);
    unimplemented(vmm.take(TakeRequest::default()).await);
    unimplemented(vmm.start(StartRequest::default()).await);
    unimplemented(vmm.stop(StopRequest::default()).await);
    unimplemented(vmm.pause(PauseRequest::default()).await);
    unimplemented(vmm.resume(ResumeRequest::default()).await);
    unimplemented(vmm.hibernate(HibernateRequest::default()).await);
    unimplemented(vmm.resize(ResizeRequest::default()).await);
    unimplemented(vmm.plug(PlugRequest::default()).await);
    unimplemented(vmm.unplug(UnplugRequest::default()).await);
    unimplemented(vmm.changes(ChangesRequest::default()).await);
    unimplemented(vmm.console(tokio_stream::empty()).await);

    drop(vmm);
    assert!(running.stop().await.success());
    assert!(!orders.exists());
}

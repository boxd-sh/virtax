#![allow(clippy::unwrap_used, clippy::expect_used)]

mod fake;

use fake::Fake;
use virtax::{Bytes, Size};
use virtax_client::api::machine as m;
use virtax_machine::proto as model;

async fn asked_size(size: Size) -> (u32, u64) {
    let (fake, client) = Fake::start().await;
    client
        .machines()
        .create_oci("dsk_boot", size)
        .await
        .unwrap();
    let [asked] = fake
        .asked::<m::CreateRequest>("Machine.Create")
        .try_into()
        .unwrap();
    let Some(model::start::From::Oci(oci)) = asked.start.unwrap().from else {
        panic!("not an oci start")
    };
    let size = oci.size.unwrap();
    (size.cpus, size.memory)
}

#[tokio::test]
async fn a_machine_made_without_a_size_has_one_processor_and_one_gib() {
    assert_eq!(asked_size(Size::default()).await, (1, 1 << 30));
}

#[tokio::test]
async fn given_one_of_the_two_the_other_is_still_its_default() {
    assert_eq!(asked_size(Size::default().cpus(4)).await, (4, 1 << 30));
    assert_eq!(
        asked_size(Size::default().memory(Bytes::gib(8))).await,
        (1, 8 << 30)
    );
}

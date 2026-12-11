#![allow(clippy::unwrap_used, clippy::expect_used)]

mod fake;

use std::time::Duration;

use fake::Fake;
use virtax::{Error, Invalid, RecordKind};
use virtax_client::api::zone as z;

#[tokio::test]
async fn a_record_set_without_a_ttl_reads_back_with_five_minutes() {
    let (fake, client) = Fake::start().await;
    let zone = client.zone("zon_1");
    let set = zone.set("www", RecordKind::A, ["192.0.2.1"]).await.unwrap();
    let [asked] = fake.asked::<z::SetRequest>("Zone.Set").try_into().unwrap();
    assert_eq!(asked.ttl, 300);
    assert_eq!(set.records[0].ttl, Duration::from_secs(300));
    let read = zone.get().await.unwrap();
    assert_eq!(read.records[0].ttl, Duration::from_secs(300));
}

#[tokio::test]
async fn a_record_set_with_a_ttl_keeps_it() {
    let (_fake, client) = Fake::start().await;
    let zone = client.zone("zon_1");
    zone.set("www", RecordKind::A, ["192.0.2.1"])
        .ttl(Duration::from_secs(60))
        .await
        .unwrap();
    let read = zone.get().await.unwrap();
    assert_eq!(read.records[0].ttl, Duration::from_secs(60));
}

#[tokio::test]
async fn a_ttl_of_nothing_given_is_still_refused_with_controls_words() {
    let (_fake, client) = Fake::start().await;
    let refused = client
        .zone("zon_1")
        .set("www", RecordKind::A, ["192.0.2.1"])
        .ttl(Duration::ZERO)
        .await
        .unwrap_err();
    assert!(
        matches!(&refused, Error::Invalid(Invalid::NotGiven { field }) if field == "ttl"),
        "{refused:?}"
    );
    assert_eq!(refused.to_string(), "the request leaves out ttl");
}

#[tokio::test]
async fn what_is_left_out_is_named_in_controls_order_zone_name_values_then_ttl() {
    let (_fake, client) = Fake::start().await;
    let zone = client.zone("zon_1");
    let no_values: [&str; 0] = [];
    let refused = zone
        .set("www", RecordKind::A, no_values)
        .ttl(Duration::ZERO)
        .await
        .unwrap_err();
    assert_eq!(refused.to_string(), "the request leaves out values");
    let refused = zone.set("", RecordKind::A, no_values).await.unwrap_err();
    assert_eq!(refused.to_string(), "the request leaves out name");
}

#[tokio::test]
async fn the_last_ttl_given_wins_and_a_reused_builder_without_one_sends_five_minutes() {
    let (fake, client) = Fake::start().await;
    let setting = client
        .zone("zon_1")
        .set("www", RecordKind::A, ["192.0.2.1"]);
    setting
        .clone()
        .ttl(Duration::from_secs(60))
        .ttl(Duration::from_secs(120))
        .await
        .unwrap();
    setting.await.unwrap();
    let ttls: Vec<u64> = fake
        .asked::<z::SetRequest>("Zone.Set")
        .into_iter()
        .map(|set| set.ttl)
        .collect();
    assert_eq!(ttls, [120, 300]);
}

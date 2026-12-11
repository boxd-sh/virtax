#![allow(clippy::unwrap_used, clippy::expect_used)]

mod fake;

use std::time::Duration;

use fake::{Fake, placed};
use virtax::{Bytes, Error, Given, Invalid, RecordKind};
use virtax_machine::proto as model;

fn refused(answer: Result<impl std::fmt::Debug, Error>) -> (String, Given) {
    match answer {
        Err(Error::Invalid(Invalid::NotAsGiven { field, given })) => (field, given),
        other => panic!("not refused as not as given: {other:?}"),
    }
}

#[tokio::test]
async fn a_length_of_time_finer_than_its_field_counts_in_is_refused_before_anything_is_sent() {
    let (fake, client) = Fake::start().await;
    let machine = client.machine("mch_1");
    let finer = [
        Duration::from_millis(500),
        Duration::from_millis(1500),
        Duration::from_nanos(1),
    ];
    for span in finer {
        assert_eq!(
            refused(
                client
                    .zone("zon_1")
                    .set("www", RecordKind::A, ["192.0.2.1"])
                    .ttl(span)
                    .await
            ),
            ("ttl".to_owned(), Given::Span(span))
        );
        assert_eq!(
            refused(machine.stop().grace(span).await),
            ("grace".to_owned(), Given::Span(span))
        );
        assert_eq!(
            refused(machine.stop().grace(span).wait().await),
            ("grace".to_owned(), Given::Span(span))
        );
    }
    for span in [Duration::from_micros(1500), Duration::from_nanos(1)] {
        assert_eq!(
            refused(machine.move_().held_still_at_most(span).await),
            ("held_still_at_most".to_owned(), Given::Span(span))
        );
        assert_eq!(
            refused(machine.move_().held_still_at_most(span).wait().await),
            ("held_still_at_most".to_owned(), Given::Span(span))
        );
    }
    assert!(fake.methods().is_empty(), "{:?}", fake.methods());
}

#[tokio::test]
async fn more_than_the_field_holds_is_refused_before_anything_is_sent() {
    let (fake, client) = Fake::start().await;
    let machine = client.machine("mch_1");
    let longest =
        Duration::from_millis(u64::try_from(i64::MAX).unwrap()) + Duration::from_millis(1);
    assert_eq!(
        refused(machine.move_().held_still_at_most(longest).await),
        ("held_still_at_most".to_owned(), Given::Span(longest))
    );
    assert_eq!(
        refused(machine.move_().held_still_at_most(Duration::MAX).await),
        ("held_still_at_most".to_owned(), Given::Span(Duration::MAX))
    );
    let mut wide = placed("mch_1", model::Phase::Running);
    if let Some(shape) = wide.shape.as_mut() {
        shape.cpus = u32::MAX;
        shape.memory = u64::MAX;
    }
    fake.state.put(wide);
    assert_eq!(
        refused(machine.add_cpus(1).await),
        ("cpus".to_owned(), Given::Total(u128::from(u32::MAX) + 1))
    );
    assert_eq!(
        refused(machine.add_memory(Bytes::new(1)).await),
        ("memory".to_owned(), Given::Total(u128::from(u64::MAX) + 1))
    );
    assert!(
        !fake
            .methods()
            .iter()
            .any(|method| method == "Machine.Resize" || method == "Machine.Move"),
        "{:?}",
        fake.methods()
    );
}

#[tokio::test]
async fn a_number_its_field_carries_goes_out_as_it_was_given() {
    let (fake, client) = Fake::start().await;
    fake.state.put(placed("mch_1", model::Phase::Running));
    let machine = client.machine("mch_1");
    machine.stop().grace(Duration::from_secs(7)).await.unwrap();
    machine
        .move_()
        .held_still_at_most(Duration::from_millis(50))
        .await
        .unwrap();
    let [stop] = fake
        .asked::<virtax_client::api::machine::StopRequest>("Machine.Stop")
        .try_into()
        .unwrap();
    assert_eq!(stop.grace, Some(7));
    let [moved] = fake
        .asked::<virtax_client::api::machine::MoveRequest>("Machine.Move")
        .try_into()
        .unwrap();
    assert_eq!(moved.held_still_at_most, Some(50));
    assert_eq!(Bytes::tib(1 << 23).get(), 1 << 63);
}

#[tokio::test]
async fn a_size_worked_out_past_what_a_field_holds_is_kept_whole_and_refused_at_send() {
    let (fake, client) = Fake::start().await;
    fake.state.put(placed("mch_1", model::Phase::Running));
    let past = Bytes::tib(1 << 24);
    let whole = 1_u128 << 64;
    assert_eq!(past.whole(), whole);
    assert_eq!(past.get(), u64::MAX);
    assert_eq!(past.to_string(), "16777216 TiB");
    assert_eq!(Bytes::gib(u64::MAX).whole(), u128::from(u64::MAX) << 30);
    let given = |field: &str| (field.to_owned(), Given::Total(whole));
    assert_eq!(
        refused(client.disks().create(past).await),
        ("size".to_owned(), Given::Total(whole))
    );
    assert_eq!(
        refused(client.disk("dsk_1").grow(past).await),
        ("size".to_owned(), Given::Total(whole))
    );
    assert_eq!(
        refused(
            client
                .machines()
                .create_oci("dsk_boot", virtax::Size::new(1, past))
                .await
        ),
        given("start.oci.size.memory")
    );
    assert_eq!(
        refused(
            client
                .machines()
                .create_oci("dsk_boot", virtax::Size::new(1, past))
                .wait()
                .await
        ),
        given("start.oci.size.memory")
    );
    assert_eq!(
        refused(
            client
                .machines()
                .create_efi(
                    "dsk_boot",
                    virtax::Size::new(1, Bytes::gib(1)).most(virtax::Most::default().memory(past))
                )
                .await
        ),
        given("start.efi.size.most.memory")
    );
    assert_eq!(
        refused(client.machine("mch_1").resize().memory(past).await),
        given("memory")
    );
    assert_eq!(
        refused(client.machine("mch_1").add_memory(past).await),
        ("memory".to_owned(), Given::Total(whole + (1 << 30)))
    );
    assert!(
        !fake.methods().iter().any(|method| [
            "Disk.Create",
            "Disk.Grow",
            "Machine.Create",
            "Machine.Resize"
        ]
        .contains(&method.as_str())),
        "{:?}",
        fake.methods()
    );
}

#[test]
fn nothing_outside_the_one_function_turns_a_span_or_a_sum_into_a_wire_number() {
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let forbidden = [
        "as_secs",
        "as_millis",
        "as_micros",
        "as_nanos",
        "saturating_",
        " as u32",
        " as u64",
        " as i64",
        " as u16",
    ];
    let mut found = Vec::new();
    for entry in std::fs::read_dir(&source).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if ["wire.rs", "units.rs", "json.rs"].contains(&name.as_str())
            || path.extension().is_none_or(|extension| extension != "rs")
        {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for (at, line) in text.lines().enumerate() {
            if !line.trim_start().starts_with("//")
                && forbidden.iter().any(|word| line.contains(word))
            {
                found.push(format!("{name}:{}: {}", at + 1, line.trim()));
            }
        }
    }
    assert!(
        found.is_empty(),
        "use wire::as_given:\n{}",
        found.join("\n")
    );
}

use super::*;

#[test]
fn reads_join_near_wants_of_a_key_and_split_long_ones() {
    let (a, b) = (Key::new("a").expect("key"), Key::new("b").expect("key"));
    let mut bufs: Vec<Vec<u8>> = vec![
        vec![0; 10],
        vec![0; 10],
        vec![0; 25],
        vec![0; 10],
        vec![0; 4],
    ];
    let [one, two, long, far, other] = &mut bufs[..] else {
        unreachable!()
    };
    let mut wants = [
        Want {
            key: &a,
            at: 30,
            into: two,
        },
        Want {
            key: &a,
            at: 0,
            into: one,
        },
        Want {
            key: &a,
            at: 100,
            into: long,
        },
        Want {
            key: &a,
            at: 1000,
            into: far,
        },
        Want {
            key: &b,
            at: 0,
            into: other,
        },
    ];
    let settings = FetchSettings {
        part: NonZeroU64::new(20).expect("not 0"),
        join_gap: 20,
        ..FetchSettings::default()
    };
    let reads: Vec<(String, Vec<(u64, usize)>)> = plan(&mut wants, &settings)
        .iter()
        .map(|read| {
            (
                read.key.as_str().to_owned(),
                read.pieces
                    .iter()
                    .map(|piece| (piece.at, piece.into.len()))
                    .collect(),
            )
        })
        .collect();
    assert_eq!(
        reads,
        [
            ("a".to_owned(), vec![(0, 10)]),
            ("a".to_owned(), vec![(30, 10)]),
            ("a".to_owned(), vec![(100, 20)]),
            ("a".to_owned(), vec![(120, 5)]),
            ("a".to_owned(), vec![(1000, 10)]),
            ("b".to_owned(), vec![(0, 4)]),
        ]
    );
    let settings = FetchSettings {
        join_gap: 20,
        ..FetchSettings::default()
    };
    let joined = plan(&mut wants, &settings);
    assert_eq!(joined[0].pieces.len(), 2, "0..10 and 30..40 are 20 apart");
    assert_eq!(joined[0].span(), 40);
}

#[test]
fn the_limit_halves_on_slow_down_once_a_burst_and_grows_back_one_at_a_time() {
    let limit = Limit::new(
        InFlight::Adaptive {
            first: NonZeroUsize::new(16).expect("not 0"),
            most: NonZeroUsize::new(18).expect("not 0"),
        },
        Duration::from_millis(20),
        Duration::from_secs(1),
    );
    limit.slowed();
    limit.slowed();
    assert_eq!(limit.limit(), 8);
    assert_eq!(limit.semaphore.available_permits(), 8);
    assert!(
        locked(&limit.state).quiet_until.is_some(),
        "a pause after a SlowDown"
    );
    for _ in 0..8 {
        limit.answered();
    }
    assert_eq!(limit.limit(), 9);
    assert_eq!(limit.semaphore.available_permits(), 9);
    for _ in 0..200 {
        limit.answered();
    }
    assert_eq!(limit.limit(), 18);
}

#[test]
fn a_learned_quantile_waits_for_enough_samples() {
    let mut learned = Learned::default();
    for ms in 1..=31 {
        learned.add(4096, Duration::from_millis(ms));
    }
    assert_eq!(learned.quantile(4096, 0.9), None);
    learned.add(4096, Duration::from_millis(32));
    assert_eq!(learned.quantile(4000, 0.5), Some(Duration::from_millis(16)));
    assert_eq!(learned.quantile(1 << 20, 0.5), None, "another size class");
}

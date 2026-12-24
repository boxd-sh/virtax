//! What a worker hears of the command's ends (initService.ended), and the
//! hold of a machine going off until it has heard.

use virtax_init_proto::init::end::How;

use super::*;

fn ended(answer: &virtax_init_proto::init::EndedAnswer) -> Option<(u64, How)> {
    answer
        .end
        .as_ref()
        .map(|end| (end.number, end.how.clone().expect("an end says how")))
}

#[tokio::test(start_paused = true)]
async fn an_end_past_the_number_asked_is_answered_at_once_and_one_to_come_when_it_comes() {
    let told = Told::new(None, 0, false);
    told.record(Ending::Code(3), true);
    assert_eq!(ended(&told.answer(0).await), Some((1, How::Code(3))));
    let told = Arc::new(told);
    let asking = tokio::spawn({
        let told = Arc::clone(&told);
        async move { told.answer(1).await }
    });
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(!asking.is_finished(), "nothing new has ended");
    told.record(Ending::Signal(libc::SIGKILL), true);
    let answer = asking.await.unwrap();
    assert_eq!(ended(&answer), Some((2, How::Signal("KILL".into()))));
}

#[tokio::test(start_paused = true)]
async fn an_ask_with_no_end_to_come_is_answered_with_none_after_half_a_minute() {
    let told = Told::new(None, 0, false);
    let asked = tokio::time::Instant::now();
    assert_eq!(told.answer(0).await.end, None);
    assert_eq!(asked.elapsed(), ENDED_WAIT);
    told.record(Ending::Code(0), true);
    let asked = tokio::time::Instant::now();
    assert_eq!(told.answer(1).await.end, None, "nothing past the last end");
    assert_eq!(asked.elapsed(), ENDED_WAIT);
}

/// A caller whose number is past the machine's (it asked another machine, or
/// before the machine was started again) is told the last end at once.
#[tokio::test(start_paused = true)]
async fn a_number_past_the_machine_s_is_answered_with_its_last_end_at_once() {
    let told = Told::new(None, 0, false);
    told.record(Ending::Code(1), true);
    let asked = tokio::time::Instant::now();
    assert_eq!(ended(&told.answer(7).await), Some((1, How::Code(1))));
    assert_eq!(asked.elapsed(), Duration::ZERO);
    assert_eq!(
        *told.heard.borrow(),
        0,
        "an ask past every end hears none of them"
    );
}

#[test]
fn an_end_says_its_code_or_its_signal_by_name() {
    assert_eq!(end(4, Ending::Code(127), true).how, Some(How::Code(127)));
    assert_eq!(
        end(1, Ending::Signal(libc::SIGTERM), true).how,
        Some(How::Signal("TERM".into()))
    );
    assert_eq!(
        end(1, Ending::Signal(99), false).how,
        Some(How::Signal("99".into()))
    );
}

#[tokio::test(start_paused = true)]
async fn a_machine_whose_worker_never_asks_is_not_held() {
    let told = Told::new(None, 0, false);
    let number = told.record(Ending::Code(0), true);
    let held = tokio::time::Instant::now();
    assert_eq!(told.held(number).await, Held::NotAsked);
    assert_eq!(held.elapsed(), Duration::ZERO);
}

#[tokio::test(start_paused = true)]
async fn a_machine_is_held_until_its_worker_asks_past_the_end_and_five_seconds_at_most() {
    let told = Arc::new(Told::new(None, 0, false));
    let number = told.record(Ending::Code(2), true);
    assert_eq!(ended(&told.answer(0).await), Some((1, How::Code(2))));
    let holding = tokio::spawn({
        let told = Arc::clone(&told);
        async move { told.held(number).await }
    });
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!holding.is_finished(), "held until the worker asks past it");
    let asking = tokio::spawn({
        let told = Arc::clone(&told);
        async move { told.answer(number).await }
    });
    assert_eq!(holding.await.unwrap(), Held::Heard);
    asking.abort();

    let number = told.record(Ending::Code(3), true);
    let held = tokio::time::Instant::now();
    assert_eq!(told.held(number).await, Held::NotTaken);
    assert_eq!(held.elapsed(), HOLD);
}

/// A worker counts as asking while an ask waits, and for a while after its
/// last: a worker that stopped asking long ago is not waited for.
#[tokio::test(start_paused = true)]
async fn a_worker_that_asked_long_ago_is_not_waited_for() {
    let told = Told::new(None, 0, false);
    told.record(Ending::Code(0), true);
    assert!(told.answer(0).await.end.is_some());
    assert!(told.asked());
    tokio::time::sleep(ASKING).await;
    assert!(!told.asked());
}

/// What a machine carried on knows: the number and the last end go with it,
/// so the worker there, asking from 0, is told the last end at once; a
/// machine made from another machine's point starts with none.
#[tokio::test(start_paused = true)]
async fn a_machine_carried_on_tells_its_last_end_and_one_made_from_another_s_point_none() {
    let carried = Told::new(Some((2, Ending::Code(5), true)), 2, true);
    assert_eq!(ended(&carried.answer(0).await), Some((2, How::Code(5))));
    assert!(carried.asked());
    carried.forget();
    let asked = tokio::time::Instant::now();
    assert_eq!(carried.answer(0).await.end, None);
    assert_eq!(asked.elapsed(), ENDED_WAIT);
    assert_eq!(
        carried.record(Ending::Code(0), true),
        1,
        "its ends are counted from one"
    );

    let named = |machine: &str| BeginRequest {
        machine: machine.into(),
        ..BeginRequest::default()
    };
    assert!(made_from_another(Some(&named("mch_a")), &named("mch_b")));
    assert!(!made_from_another(Some(&named("mch_a")), &named("mch_a")));
    assert!(
        !made_from_another(None, &named("mch_a")),
        "a machine just started"
    );
}

#[tokio::test(start_paused = true)]
async fn an_end_says_whether_the_machine_goes_off_after_it() {
    let told = Told::new(None, 0, false);
    told.record(Ending::Code(1), false);
    let answer = told.answer(0).await;
    assert_eq!(
        answer.end.map(|end| (end.number, end.goes_off)),
        Some((1, false))
    );
    told.record(Ending::Code(0), true);
    let answer = told.answer(1).await;
    assert_eq!(
        answer.end.map(|end| (end.number, end.goes_off)),
        Some((2, true))
    );
}

/// The machine goes off after an end unless init starts the command again
/// or the command asked the machine to restart; never after one init's own
/// stop brought about.
#[test]
fn whether_the_machine_goes_off_follows_when_it_ends() {
    let state = |policy: WhenItEnds, stopping: bool| State {
        begun: Some(BeginRequest {
            run: Some(virtax_init_proto::init::Run {
                when_it_ends: policy.into(),
                ..virtax_init_proto::init::Run::default()
            }),
            ..BeginRequest::default()
        }),
        stopping,
        ..State::default()
    };
    let (ok, failed) = (Ending::Code(0), Ending::Code(2));
    let (hangup, interrupt) = (Ending::Signal(libc::SIGHUP), Ending::Signal(libc::SIGINT));
    for (policy, ending, off) in [
        (WhenItEnds::Stop, ok, true),
        (WhenItEnds::Stop, failed, true),
        (WhenItEnds::Restart, ok, false),
        (WhenItEnds::Restart, failed, false),
        (WhenItEnds::RestartOnFailure, ok, true),
        (WhenItEnds::RestartOnFailure, failed, false),
        (WhenItEnds::Restart, interrupt, true),
        (WhenItEnds::Stop, hangup, false),
    ] {
        assert_eq!(
            goes_off(&state(policy, false), ending),
            off,
            "{policy:?} {ending:?}"
        );
    }
    for policy in [
        WhenItEnds::Stop,
        WhenItEnds::Restart,
        WhenItEnds::RestartOnFailure,
    ] {
        for ending in [ok, failed, interrupt] {
            assert!(
                !goes_off(&state(policy, true), ending),
                "an end init's own stop brought about: {policy:?} {ending:?}"
            );
        }
    }
}

//! Public 3176: a follower of a machine's log that reads slowly gets every
//! line the log still keeps, through the logs call itself.

use tokio_stream::StreamExt as _;

use super::*;

#[tokio::test]
async fn a_slow_follower_of_the_logs_gets_every_line_the_log_still_keeps() {
    let machine = Machine::resume(Handoff::default());
    let mut lines = machine.logs(&LogsRequest {
        follow: Some(true),
        tail: None,
    });
    for number in 0..5_000 {
        machine.log.write(
            virtax_init_proto::init::Stream::Output,
            number.to_string().as_bytes(),
        );
    }
    let mut came = Vec::new();
    while came.len() < 5_000 {
        let line = tokio::time::timeout(std::time::Duration::from_secs(5), lines.next())
            .await
            .unwrap_or_else(|_| panic!("the follow stood still after {} lines", came.len()))
            .unwrap_or_else(|| panic!("the follow ended after {} lines", came.len()))
            .unwrap_or_else(|status| {
                panic!("the follow failed after {} lines: {status}", came.len())
            });
        came.push(line.line);
    }
    let written: Vec<String> = (0..5_000).map(|number: u32| number.to_string()).collect();
    let first_gap = came
        .iter()
        .zip(&written)
        .position(|(came, written)| came != written);
    assert_eq!(first_gap, None, "the follow left lines out");
}

/// A follower further behind than the log keeps is told so, with how many
/// lines it missed: never a gap it does not know of.
#[tokio::test]
async fn a_follower_further_behind_than_the_log_keeps_is_told_how_many_it_missed() {
    let machine = Machine::resume(Handoff::default());
    let mut lines = machine.logs(&LogsRequest {
        follow: Some(true),
        tail: None,
    });
    for number in 0..crate::log::KEPT * 2 {
        machine.log.write(
            virtax_init_proto::init::Stream::Output,
            number.to_string().as_bytes(),
        );
    }
    let mut came = 0;
    let failed = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), lines.next())
            .await
            .expect("the follow stands still")
        {
            Some(Ok(_)) => came += 1,
            Some(Err(status)) => break status,
            None => panic!("the follow ended after {came} lines, nothing said"),
        }
    };
    assert_eq!(failed.code(), tonic::Code::DataLoss, "{failed}");
    assert!(
        failed
            .message()
            .contains(" lines were written and no longer kept"),
        "{failed}"
    );
}

/// A plain tail, with no follow, gives the lines it gave before: all that is
/// kept, or its last ones, and then ends, though lines go on being written.
#[tokio::test]
async fn a_plain_tail_gives_what_is_kept_and_ends() {
    let machine = Machine::resume(Handoff::default());
    for number in 0..1_000 {
        machine.log.write(
            virtax_init_proto::init::Stream::Output,
            number.to_string().as_bytes(),
        );
    }
    for tail in [None, Some(5)] {
        let kept: Vec<String> = machine
            .log
            .kept()
            .into_iter()
            .map(|line| line.line)
            .collect();
        let wanted = match tail {
            Some(tail) => kept[kept.len() - usize::try_from(tail).unwrap_or(0)..].to_vec(),
            None => kept,
        };
        let mut lines = machine.logs(&LogsRequest {
            follow: Some(false),
            tail,
        });
        machine.log.write(
            virtax_init_proto::init::Stream::Output,
            b"after the tail began",
        );
        let mut came = Vec::new();
        while let Some(line) = tokio::time::timeout(std::time::Duration::from_secs(5), lines.next())
            .await
            .expect("the tail ends")
        {
            came.push(line.expect("a line").line);
        }
        assert_eq!(came, wanted, "tail {tail:?}");
    }
}

/// A plain read, with no follow, that falls further behind than the log
/// keeps ends there, told how many lines were let go before it reached them
/// and that the log is not shown past them: words of its own, not a
/// follow's.
#[tokio::test]
async fn a_plain_read_told_data_lost_hears_that_the_log_is_not_shown_past_them() {
    let machine = Machine::resume(Handoff::default());
    for number in 0..crate::log::KEPT {
        machine.log.write(
            virtax_init_proto::init::Stream::Output,
            number.to_string().as_bytes(),
        );
    }
    let mut lines = machine.logs(&LogsRequest {
        follow: Some(false),
        tail: None,
    });
    for number in 0..crate::log::KEPT {
        machine.log.write(
            virtax_init_proto::init::Stream::Output,
            number.to_string().as_bytes(),
        );
    }
    let failed = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), lines.next())
            .await
            .expect("the read goes on")
        {
            Some(Ok(_)) => {}
            Some(Err(status)) => break status,
            None => panic!("the read ended as if whole"),
        }
    };
    assert_eq!(failed.code(), tonic::Code::DataLoss, "{failed}");
    assert!(
        failed
            .message()
            .ends_with(" lines were written and no longer kept before this read reached them; the log is not shown past them"),
        "{failed}"
    );
}

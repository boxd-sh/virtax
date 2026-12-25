#![allow(clippy::unwrap_used, clippy::expect_used)]

mod fake;

use fake::{Fake, failure};
use prost::Message;
use tokio_stream::StreamExt;
use tonic::Code;
use virtax::{Conflict, Error, Phase, Unavailable};
use virtax_client::api::machine as api;
use virtax_client::api::machine::console_request::Request as Console;

#[tokio::test]
async fn the_console_names_the_machine_first_then_types_what_it_is_given_and_gives_back_what_it_writes()
 {
    let (fake, client) = Fake::start().await;
    fake.stream(
        "Machine.Console",
        &[
            api::Chunk {
                bytes: b"login: ".to_vec(),
            },
            api::Chunk {
                bytes: b"root\r\n".to_vec(),
            },
        ],
    );
    let written: Vec<Vec<u8>> = client
        .machine("mch_1")
        .console(tokio_stream::iter([b"ro".to_vec(), b"ot\r".to_vec()]))
        .await
        .unwrap()
        .map(Result::unwrap)
        .collect()
        .await;
    assert_eq!(written, [b"login: ".to_vec(), b"root\r\n".to_vec()]);
    let asked: Vec<Option<Console>> = fake
        .asked::<api::ConsoleRequest>("Machine.Console")
        .into_iter()
        .map(|message| message.request)
        .collect();
    assert_eq!(
        asked,
        [
            Some(Console::Machine("mch_1".into())),
            Some(Console::Typed(api::Chunk {
                bytes: b"ro".to_vec()
            })),
            Some(Console::Typed(api::Chunk {
                bytes: b"ot\r".to_vec()
            })),
        ],
        "one call: the machine, then each piece typed, in order"
    );
}

#[tokio::test]
async fn a_console_refused_or_cut_comes_typed() {
    let (fake, client) = Fake::start().await;
    fake.fail(
        "Machine.Console",
        failure(
            Code::FailedPrecondition,
            "the machine cannot do this in the phase it is in",
            "virtax.machine.WrongPhase",
            virtax_machine::proto::WrongPhase {
                phase: virtax_machine::proto::Phase::Stopped.into(),
                toward: None,
            }
            .encode_to_vec(),
        ),
    );
    let refused = client
        .machine("mch_1")
        .console(tokio_stream::empty())
        .await
        .err()
        .unwrap();
    assert!(
        matches!(
            refused,
            Error::Conflict(Conflict::WrongPhase {
                phase: Phase::Stopped,
                ..
            })
        ),
        "{refused:?}"
    );

    fake.stream(
        "Machine.Console",
        &[api::Chunk {
            bytes: b"$ ".to_vec(),
        }],
    );
    fake.end_with("Machine.Console", || {
        failure(
            Code::Unavailable,
            "the machine's worker, or init in the machine, does not answer",
            "virtax.control.inside.Unreachable",
            virtax_client::api::inside::Unreachable {
                machine: "mch_1".into(),
            }
            .encode_to_vec(),
        )
    });
    let written: Vec<Result<Vec<u8>, Error>> = client
        .machine("mch_1")
        .console(tokio_stream::empty())
        .await
        .unwrap()
        .collect()
        .await;
    let [Ok(first), Err(cut)] = written.as_slice() else {
        panic!("{written:?}")
    };
    assert_eq!(first, b"$ ");
    assert!(
        matches!(cut, Error::Unavailable(Unavailable::Unreachable { machine }) if machine.as_str() == "mch_1"),
        "{cut:?}"
    );
}

/// What is typed into a console arrives whole and in order however it was cut: a piece larger than a message may be
/// is cut by the SDK.
#[tokio::test]
async fn what_is_typed_into_a_console_larger_than_a_message_arrives_whole() {
    const MIB: usize = 1 << 20;
    let (fake, client) = Fake::start().await;
    fake.stream(
        "Machine.Console",
        &[api::Chunk {
            bytes: b"ok".to_vec(),
        }],
    );
    let whole: Vec<u8> = [vec![b'a'; MIB], vec![b'b'; 5 * MIB], vec![b'c'; MIB]].concat();
    let written: Vec<Vec<u8>> = client
        .machine("mch_1")
        .console(tokio_stream::iter([whole.clone()]))
        .await
        .unwrap()
        .map(Result::unwrap)
        .collect()
        .await;
    assert_eq!(written, [b"ok".to_vec()]);
    let typed: Vec<Vec<u8>> = fake
        .asked::<api::ConsoleRequest>("Machine.Console")
        .into_iter()
        .filter_map(|message| match message.request {
            Some(Console::Typed(chunk)) => Some(chunk.bytes),
            _ => None,
        })
        .collect();
    assert!(
        typed
            .iter()
            .all(|piece| !piece.is_empty() && piece.len() <= MIB)
    );
    assert!(typed.concat() == whole);
}

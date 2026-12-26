mod common;

use std::time::Duration;

use common::{assets, start};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::transport::Channel;
use tonic::{Code, Streaming};
use virtax_init_proto::init::init_client::InitClient;
use virtax_init_proto::init::{
    Chunk, ExecRequest, JoinRequest, Signal, Terminal, Typed, Written, exited, typed, written,
};

const WAIT: Duration = Duration::from_secs(10);

#[derive(Debug, Default)]
struct Seen {
    output: String,
    /// How many bytes of output and errors were said.
    had: u64,
    /// What a join was first told the command had read of what was typed.
    read: Option<u64>,
    /// How many bytes a join was told are gone.
    missed: u64,
    exited: Option<exited::Exited>,
    taken: bool,
    ended: bool,
}

fn me() -> String {
    nix::unistd::getuid().to_string()
}

fn kept(name: &str, script: &str, terminal: bool) -> ExecRequest {
    ExecRequest {
        command: vec!["sh".to_owned(), "-c".to_owned(), script.to_owned()],
        user: Some(me()),
        keep: Some(true),
        name: Some(name.to_owned()),
        terminal: terminal.then_some(Terminal {
            columns: 80,
            rows: 24,
        }),
        ..ExecRequest::default()
    }
}

fn typed_in(bytes: &[u8]) -> Typed {
    Typed {
        typed: Some(typed::Typed::Chunk(Chunk {
            bytes: bytes.to_vec(),
            ended: false,
            cut: false,
        })),
    }
}

async fn exec(
    channel: &Channel,
    request: ExecRequest,
) -> Result<(mpsc::Sender<ExecRequest>, Streaming<Written>), tonic::Status> {
    let (send, receive) = mpsc::channel(16);
    send.send(request)
        .await
        .expect("the exec takes its request");
    let answers = InitClient::new(channel.clone())
        .exec(ReceiverStream::new(receive))
        .await?
        .into_inner();
    Ok((send, answers))
}

async fn join(
    channel: &Channel,
    name: &str,
) -> Result<(mpsc::Sender<JoinRequest>, Streaming<Written>), tonic::Status> {
    join_having(channel, name, None).await
}

/// A join that says how many bytes of what the command wrote its caller has
/// had.
async fn join_having(
    channel: &Channel,
    name: &str,
    had: Option<u64>,
) -> Result<(mpsc::Sender<JoinRequest>, Streaming<Written>), tonic::Status> {
    let (send, receive) = mpsc::channel(16);
    send.send(JoinRequest {
        exec: name.to_owned(),
        typed: None,
        had,
    })
    .await
    .expect("the join takes its request");
    let answers = InitClient::new(channel.clone())
        .join(ReceiverStream::new(receive))
        .await?
        .into_inner();
    Ok((send, answers))
}

/// Reads what is said until the output holds `wanted`, or the call ends.
async fn until(answers: &mut Streaming<Written>, seen: &mut Seen, wanted: &str) {
    let reading = async {
        while !seen.output.contains(wanted) && !seen.ended {
            match answers.message().await {
                Ok(Some(Written {
                    written: Some(said),
                })) => match said {
                    written::Written::Output(bytes) | written::Written::Errors(bytes) => {
                        seen.had += bytes.len() as u64;
                        seen.output += &String::from_utf8_lossy(&bytes);
                    }
                    written::Written::Exited(exited) => seen.exited = exited.exited,
                    written::Written::Taken(_) => seen.taken = true,
                    written::Written::Joined(joined) => seen.read = Some(joined.read),
                    written::Written::Missed(missed) => seen.missed += missed,
                },
                Ok(Some(Written { written: None })) => {}
                Ok(None) | Err(_) => seen.ended = true,
            }
        }
    };
    tokio::time::timeout(WAIT, reading)
        .await
        .unwrap_or_else(|_| panic!("{wanted:?} never came; seen {seen:?}"));
}

/// Reads what is said until the call ends.
async fn to_the_end(answers: &mut Streaming<Written>, seen: &mut Seen) {
    until(answers, seen, "\u{0}never said").await;
}

#[tokio::test]
async fn a_kept_named_command_whose_caller_went_away_is_joined_with_what_it_wrote_meanwhile_and_takes_input()
 {
    let assets = assets();
    let (running, channel) = start(&assets).await;
    let script = "echo first; sleep 1; echo meanwhile; read line; echo \"got $line\"";
    let (send, mut answers) = exec(&channel, kept("shell", script, true))
        .await
        .expect("the command starts");
    until(&mut answers, &mut Seen::default(), "first").await;
    drop(answers);
    drop(send);
    tokio::time::sleep(Duration::from_secs(2)).await;

    let (typing, mut answers) = join(&channel, "shell").await.expect("the command is kept");
    let mut seen = Seen::default();
    until(&mut answers, &mut seen, "meanwhile").await;
    assert!(
        !seen.output.contains("first"),
        "what the caller that went away read is not said again: {seen:?}"
    );
    typing
        .send(JoinRequest {
            exec: String::new(),
            typed: Some(typed_in(b"hello\n")),
            had: None,
        })
        .await
        .expect("the join takes what is typed");
    until(&mut answers, &mut seen, "got hello").await;
    to_the_end(&mut answers, &mut seen).await;
    assert_eq!(seen.exited, Some(exited::Exited::Code(0)), "{seen:?}");
    assert!(running.stop().await.success());
}

#[tokio::test]
async fn a_join_takes_the_command_from_the_caller_that_had_it_and_tells_that_caller() {
    let assets = assets();
    let (running, channel) = start(&assets).await;
    let (_first_typing, mut first) = exec(&channel, kept("taken", "echo ready; exec cat", true))
        .await
        .expect("the command starts");
    let mut first_seen = Seen::default();
    until(&mut first, &mut first_seen, "ready").await;

    let (typing, mut second) = join(&channel, "taken").await.expect("the command is kept");
    to_the_end(&mut first, &mut first_seen).await;
    assert!(
        first_seen.taken && first_seen.exited.is_none(),
        "the caller that had the command is told it was taken, and not that it ended: {first_seen:?}"
    );

    let mut seen = Seen::default();
    typing
        .send(JoinRequest {
            exec: String::new(),
            typed: Some(typed_in(b"echoed\n")),
            had: None,
        })
        .await
        .expect("the join takes what is typed");
    until(&mut second, &mut seen, "echoed").await;
    typing
        .send(JoinRequest {
            exec: String::new(),
            typed: Some(Typed {
                typed: Some(typed::Typed::Signal(Signal::Kill.into())),
            }),
            had: None,
        })
        .await
        .expect("the join takes a signal");
    to_the_end(&mut second, &mut seen).await;
    assert_eq!(
        seen.exited,
        Some(exited::Exited::Signal("kill".to_owned())),
        "{seen:?}"
    );
    assert!(running.stop().await.success());
}

#[tokio::test]
async fn a_kept_command_that_ended_while_nobody_had_it_says_so_to_the_first_join_only() {
    let assets = assets();
    let (running, channel) = start(&assets).await;
    let script = "echo started; sleep 0.5; echo bye; exit 7";
    let (send, mut answers) = exec(&channel, kept("brief", script, false))
        .await
        .expect("the command starts");
    until(&mut answers, &mut Seen::default(), "started").await;
    drop(answers);
    drop(send);
    tokio::time::sleep(Duration::from_secs(2)).await;

    let (_typing, mut answers) = join(&channel, "brief").await.expect("the command is kept");
    let mut seen = Seen::default();
    to_the_end(&mut answers, &mut seen).await;
    assert!(seen.output.contains("bye"), "{seen:?}");
    assert_eq!(seen.exited, Some(exited::Exited::Code(7)), "{seen:?}");

    let again = join(&channel, "brief").await.map(|_| ());
    assert_eq!(
        again.map_err(|status| status.code()),
        Err(Code::NotFound),
        "a command whose end was said is forgotten"
    );
    assert!(running.stop().await.success());
}

#[tokio::test]
async fn a_name_nothing_was_kept_under_is_no_such_exec() {
    let assets = assets();
    let (running, channel) = start(&assets).await;
    let refused = join(&channel, "nobody").await.map(|_| ());
    let status = refused.expect_err("nothing is kept under that name");
    assert_eq!(status.code(), Code::NotFound);
    assert_eq!(
        status.message(),
        "no command of that name is kept in the machine"
    );

    let mut unkept = kept("unkept", "sleep 3", false);
    unkept.keep = None;
    let (_send, _answers) = exec(&channel, unkept).await.expect("the command starts");
    let refused = join(&channel, "unkept").await.map(|_| ());
    assert_eq!(
        refused.map_err(|status| status.code()),
        Err(Code::NotFound),
        "a name means nothing without keep"
    );
    assert!(running.stop().await.success());
}

#[tokio::test]
async fn a_second_kept_command_under_a_name_that_runs_is_exec_name_taken() {
    let assets = assets();
    let (running, channel) = start(&assets).await;
    let (_send, mut answers) = exec(&channel, kept("twice", "echo up; sleep 30", false))
        .await
        .expect("the first command starts");
    until(&mut answers, &mut Seen::default(), "up").await;
    let refused = exec(&channel, kept("twice", "echo again", false))
        .await
        .map(|_| ());
    let status = refused.expect_err("the name is taken");
    assert_eq!(status.code(), Code::FailedPrecondition);
    assert_eq!(
        status.message(),
        "a command of that name runs in the machine already"
    );
    assert!(running.stop().await.success());
}

#[tokio::test]
async fn a_kept_command_nobody_has_writes_on_and_its_last_megabyte_is_kept() {
    let assets = assets();
    let (running, channel) = start(&assets).await;
    let script = "echo started; sleep 0.5; head -c 3145728 /dev/zero | tr '\\0' a; echo; echo end";
    let (send, mut answers) = exec(&channel, kept("loud", script, true))
        .await
        .expect("the command starts");
    until(&mut answers, &mut Seen::default(), "started").await;
    drop(answers);
    drop(send);
    tokio::time::sleep(Duration::from_secs(4)).await;

    let (_typing, mut answers) = join(&channel, "loud").await.expect("the command is kept");
    let mut seen = Seen::default();
    to_the_end(&mut answers, &mut seen).await;
    assert_eq!(
        seen.exited,
        Some(exited::Exited::Code(0)),
        "the command wrote 3 MiB with nobody reading and was not held up: {:?}",
        seen.exited
    );
    assert!(seen.output.trim_end().ends_with("end"));
    assert!(
        seen.output.len() <= (1 << 20) && seen.output.len() > (1 << 20) - 4096,
        "the last megabyte is kept: {} bytes",
        seen.output.len()
    );
    assert!(running.stop().await.success());
}

#[tokio::test]
async fn a_kept_named_command_runs_on_when_every_connection_to_init_breaks_and_is_joined_on_a_new_one()
 {
    let assets = assets();
    let (mut running, channel) = start(&assets).await;
    let script = "echo first; read line; echo \"got $line\"";
    let (send, mut answers) = exec(&channel, kept("survivor", script, true))
        .await
        .expect("the command starts");
    until(&mut answers, &mut Seen::default(), "first").await;
    drop(answers);
    drop(send);
    drop(channel);
    tokio::time::sleep(Duration::from_secs(1)).await;

    let channel =
        virtax_program::testing::unix(&mut running, &assets.directory.path().join("channel")).await;
    let (typing, mut answers) = join(&channel, "survivor")
        .await
        .expect("the command is kept through its connection breaking");
    typing
        .send(JoinRequest {
            exec: String::new(),
            typed: Some(typed_in(b"again\n")),
            had: None,
        })
        .await
        .expect("the join takes what is typed");
    let mut seen = Seen::default();
    until(&mut answers, &mut seen, "got again").await;
    to_the_end(&mut answers, &mut seen).await;
    assert_eq!(seen.exited, Some(exited::Exited::Code(0)), "{seen:?}");
    assert!(running.stop().await.success());
}

/// A way to init that can be cut as a move cuts it: every connection
/// through it closes at once, with what is on its way in it.
struct Cuttable {
    at: std::path::PathBuf,
    cut: tokio_util::sync::CancellationToken,
}

fn cuttable(to: std::path::PathBuf, at: std::path::PathBuf) -> Cuttable {
    let listener = tokio::net::UnixListener::bind(&at).expect("the way to init listens");
    let cut = tokio_util::sync::CancellationToken::new();
    let cutting = cut.clone();
    tokio::spawn(async move {
        loop {
            let (mut caller, _) = tokio::select! {
                accepted = listener.accept() => accepted.expect("a caller comes"),
                () = cutting.cancelled() => return,
            };
            let mut init = tokio::net::UnixStream::connect(&to)
                .await
                .expect("init answers");
            let cutting = cutting.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = tokio::io::copy_bidirectional(&mut caller, &mut init) => {}
                    () = cutting.cancelled() => {}
                }
            });
        }
    });
    Cuttable { at, cut }
}

/// The numbers `0..` said, one to a line, in `said`; panics at the first
/// that is not the next one, naming where the hole is.
fn whole_count(said: &str, count: usize, what: &str) {
    let mut next = 0;
    for line in said.lines() {
        let number: usize = line
            .parse()
            .unwrap_or_else(|_| panic!("{what}: a broken line {line:?} after {next}"));
        assert_eq!(
            number,
            next,
            "{what}: a hole of {} lines after {next}",
            number.saturating_sub(next)
        );
        next += 1;
    }
    assert_eq!(
        next,
        count,
        "{what}: a hole of {} lines after {next}, to the end",
        count - next
    );
}

/// A command writing steadily while its call breaks, as a move
/// breaks it, and joined again saying what the caller had: what the caller
/// read and what the joiner reads are what the command wrote, nothing gone
/// and nothing twice between them (well within the 4 MiB init keeps).
#[tokio::test]
async fn what_a_kept_command_wrote_reaches_the_caller_or_its_join_whole_when_its_call_breaks() {
    const LINES: usize = 50_000;
    let assets = assets();
    let (running, channel) = start(&assets).await;
    let way = cuttable(
        assets.directory.path().join("channel"),
        assets.directory.path().join("cuttable"),
    );
    let script = format!("i=0; while [ $i -lt {LINES} ]; do echo $i; i=$((i+1)); done; sleep 3");
    let (_send, mut answers) = exec(
        &virtax_guest_program::unix_channel(&way.at),
        kept("steady", &script, false),
    )
    .await
    .expect("the command starts");
    let mut first = Seen::default();
    until(&mut answers, &mut first, "\n10000\n").await;
    way.cut.cancel();
    to_the_end(&mut answers, &mut first).await;
    assert!(
        first.exited.is_none(),
        "the call broke before the command ended"
    );

    // The joiner says how much its caller had, as a gateway does.
    let (_typing, mut answers) = join_having(&channel, "steady", Some(first.had))
        .await
        .expect("the command is kept");
    let mut joined = Seen::default();
    to_the_end(&mut answers, &mut joined).await;
    assert_eq!(joined.exited, Some(exited::Exited::Code(0)), "{joined:?}");
    whole_count(
        &(first.output + &joined.output),
        LINES,
        "the caller's and the joiner's output",
    );
    assert!(running.stop().await.success());
}

/// The other way: what a caller gave a kept command's input,
/// its call broken as a move breaks it, and the rest given by a join from
/// what the join is told was read: the command read all of it, nothing gone
/// and nothing twice between the two.
#[tokio::test]
async fn what_a_caller_gave_a_kept_commands_input_reaches_it_whole_when_its_call_breaks() {
    const LINES: usize = 200_000;
    const PIECE: usize = 1_000;
    let assets = assets();
    let (running, channel) = start(&assets).await;
    let way = cuttable(
        assets.directory.path().join("channel"),
        assets.directory.path().join("cuttable"),
    );
    let file = assets.directory.path().join("read");
    let script = format!("cat > {}; echo read", file.display());
    let pieces: Vec<Vec<u8>> = (0..LINES)
        .collect::<Vec<_>>()
        .chunks(PIECE)
        .map(|lines| {
            lines
                .iter()
                .map(|line| format!("{line}\n"))
                .collect::<String>()
                .into_bytes()
        })
        .collect();
    let given = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (send, receive) = mpsc::channel(4);
    send.send(kept("reading", &script, false))
        .await
        .expect("the exec takes its request");
    let counting = std::sync::Arc::clone(&given);
    let requests =
        tokio_stream::StreamExt::map(ReceiverStream::new(receive), move |request: ExecRequest| {
            if request.typed.is_some() {
                counting.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            request
        });
    let mut answers = InitClient::new(virtax_guest_program::unix_channel(&way.at))
        .exec(requests)
        .await
        .expect("the command starts")
        .into_inner();
    let feeding = tokio::spawn({
        let pieces = pieces.clone();
        async move {
            for piece in pieces {
                let typed = ExecRequest {
                    typed: Some(typed_in(&piece)),
                    ..ExecRequest::default()
                };
                if send.send(typed).await.is_err() {
                    return;
                }
            }
        }
    });
    while given.load(std::sync::atomic::Ordering::SeqCst) < pieces.len() / 2 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    way.cut.cancel();
    to_the_end(&mut answers, &mut Seen::default()).await;
    drop(answers);
    feeding.abort();
    let (typing, mut answers) = join(&channel, "reading")
        .await
        .expect("the command is kept");
    // The join is first told how much the command has read of what was
    // typed; the joiner types again from there, as a gateway does.
    let mut told = Seen::default();
    while told.read.is_none() && !told.ended {
        let said = answers.message().await;
        match said {
            Ok(Some(Written {
                written: Some(written::Written::Joined(joined)),
            })) => told.read = Some(joined.read),
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => told.ended = true,
        }
    }
    let read = usize::try_from(told.read.expect("a join is first told what was read"))
        .expect("a size in memory");
    let all: Vec<u8> = pieces.concat();
    assert!(read <= all.len(), "read {read} of {}", all.len());
    for piece in all[read..].chunks(PIECE * 7) {
        typing
            .send(JoinRequest {
                exec: String::new(),
                typed: Some(typed_in(piece)),
                had: None,
            })
            .await
            .expect("the join takes what is typed");
    }
    typing
        .send(JoinRequest {
            exec: String::new(),
            typed: Some(Typed {
                typed: Some(typed::Typed::End(Default::default())),
            }),
            had: None,
        })
        .await
        .expect("the join takes the input's end");
    let mut seen = Seen::default();
    to_the_end(&mut answers, &mut seen).await;
    assert_eq!(seen.exited, Some(exited::Exited::Code(0)), "{seen:?}");
    whole_count(
        &std::fs::read_to_string(&file).expect("the command wrote what it read"),
        LINES,
        "what the command read",
    );
    assert!(running.stop().await.success());
}

/// A join that says what its caller had, when more than init keeps came
/// after it: told how many bytes are gone, then given the last 4 MiB whole.
#[tokio::test]
async fn a_join_past_what_init_keeps_is_told_how_much_is_gone() {
    const WROTE: u64 = 6 << 20;
    const KEPT: u64 = 4 << 20;
    let assets = assets();
    let (running, channel) = start(&assets).await;
    let script = format!("echo start; head -c {WROTE} /dev/zero | tr '\\0' a; sleep 30");
    let (send, mut answers) = exec(&channel, kept("much", &script, false))
        .await
        .expect("the command starts");
    let mut first = Seen::default();
    until(&mut answers, &mut first, "start").await;
    let had = first.had;
    drop(answers);
    drop(send);
    tokio::time::sleep(Duration::from_secs(3)).await;
    let (_typing, mut answers) = join_having(&channel, "much", Some(had))
        .await
        .expect("the command is kept");
    let (mut read, mut missed, mut given, mut whole) = (None, 0, 0u64, true);
    let reading = async {
        while given < KEPT {
            match answers.message().await {
                Ok(Some(Written {
                    written: Some(said),
                })) => match said {
                    written::Written::Joined(joined) => read = Some(joined.read),
                    written::Written::Missed(gone) => missed += gone,
                    written::Written::Output(bytes) => {
                        whole &= bytes.iter().all(|byte| *byte == b'a');
                        given += bytes.len() as u64;
                    }
                    _ => {}
                },
                Ok(_) => {}
                Err(_) => break,
            }
        }
    };
    tokio::time::timeout(WAIT, reading)
        .await
        .expect("the last 4 MiB come in time");
    assert_eq!(read, Some(0));
    // The command wrote "start\n" and then WROTE bytes; the join is owed
    // what came after what its caller had, of which init keeps the last
    // KEPT.
    let all = "start\n".len() as u64 + WROTE;
    assert_eq!(missed, all - KEPT - had, "the bytes that are gone");
    assert_eq!(given, KEPT, "the last 4 MiB");
    assert!(whole, "of what the command wrote");
    assert!(running.stop().await.success());
}

/// How a kept command ended, handed to a call that broke as it ended, is
/// kept: a join that says what its caller had is told it, and once a join
/// that had everything was told, the command is forgotten.
#[tokio::test]
async fn an_end_handed_to_a_call_that_broke_is_told_to_the_join_after_it() {
    let assets = assets();
    let (running, channel) = start(&assets).await;
    let way = cuttable(
        assets.directory.path().join("channel"),
        assets.directory.path().join("cuttable"),
    );
    let (_send, mut answers) = exec(
        &virtax_guest_program::unix_channel(&way.at),
        kept("ending", "echo start; sleep 1; echo last; exit 4", false),
    )
    .await
    .expect("the command starts");
    let mut first = Seen::default();
    until(&mut answers, &mut first, "start").await;
    tokio::time::sleep(Duration::from_millis(900)).await;
    way.cut.cancel();
    to_the_end(&mut answers, &mut first).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let (_typing, mut answers) = join_having(&channel, "ending", Some(first.had))
        .await
        .expect("the ended command is kept");
    let mut seen = Seen::default();
    to_the_end(&mut answers, &mut seen).await;
    assert_eq!(seen.exited, Some(exited::Exited::Code(4)), "{seen:?}");
    assert_eq!(
        first.output + &seen.output,
        "start\nlast\n",
        "nothing gone, nothing twice"
    );
    let (_typing, mut answers) = join_having(&channel, "ending", Some(first.had + seen.had))
        .await
        .expect("still kept: the join before had not had everything");
    let mut last = Seen::default();
    to_the_end(&mut answers, &mut last).await;
    assert_eq!(last.exited, Some(exited::Exited::Code(4)), "{last:?}");
    assert_eq!(last.had, 0, "nothing twice");
    let again = join(&channel, "ending").await;
    assert_eq!(
        again.map(|_| ()).map_err(|status| status.code()),
        Err(Code::NotFound),
        "told to a join that had everything, it is forgotten"
    );
    assert!(running.stop().await.success());
}

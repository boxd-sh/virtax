use std::sync::Arc;

use tokio::sync::mpsc;
use virtax_machine::MachineId;

use super::{Exec, Fake, JoinFailed, Typed, Written};

fn kept(name: &str, command: &str) -> Exec {
    Exec {
        command: vec!["/bin/sh".to_owned(), "-c".to_owned(), command.to_owned()],
        keep: true,
        name: Some(name.to_owned()),
        ..Exec::default()
    }
}

async fn said(written: &mut mpsc::Receiver<Written>) -> Written {
    tokio::time::timeout(std::time::Duration::from_secs(10), written.recv())
        .await
        .expect("something is said within 10 s")
        .expect("the call is open")
}

/// A join takes a kept command from whoever had it, who is told so last; the
/// join is first told what the command read; what is typed reaches the
/// command through the join; and a name nobody keeps is no command.
#[tokio::test]
async fn a_join_takes_a_kept_command_and_the_one_who_had_it_is_told() {
    let directory = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::new(directory.path().to_owned()));
    let machine = MachineId::from("m1");
    let (_typing, typed) = mpsc::channel(4);
    let mut first = fake
        .exec(&machine, kept("k1", "read line; echo got:$line"), typed)
        .await
        .unwrap();
    let (typing, typed) = mpsc::channel(4);
    let mut joined = fake.join(&machine, "k1", 0, typed).await.unwrap();
    assert_eq!(said(&mut first).await, Written::Taken);
    assert!(first.recv().await.is_none(), "nothing after taken");
    assert_eq!(
        said(&mut joined).await,
        Written::Joined(0),
        "a join is first told what the command read, as init tells it"
    );
    typing
        .send(Typed::Chunk(bytes::Bytes::from_static(b"hi\n")))
        .await
        .unwrap();
    assert_eq!(said(&mut joined).await, Written::Output("got:hi\n".into()));
    let (_typing, typed) = mpsc::channel(4);
    assert!(matches!(
        fake.join(&machine, "nobody", 0, typed).await,
        Err(JoinFailed::NoSuchExec(_))
    ));
}

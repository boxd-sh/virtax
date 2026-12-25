//! A disk a worker still holds is given to no other machine: a volume a live
//! vmm of one machine has attached is refused to a vmm of another, and the
//! one that has it is served on. A vmm of the same machine, or one that says
//! no machine (of the build before), takes it as before.

use super::*;

const ATTACH_MACHINE: &str = "VIRTAX_TEST_ATTACH_MACHINE";
/// How the helper that attaches as another process says how it went.
const ATTACHED: i32 = 0;
const REFUSED_AS_ATTACHED: i32 = 4;
const OTHERWISE: i32 = 5;

#[test]
#[ignore = "run by another test as a process of its own"]
fn helper_attach_as() {
    let (Some(blocks), Ok(volume), Ok(machine)) = (
        std::env::var_os(ATTACH_BLOCKS),
        std::env::var(ATTACH_VOLUME),
        std::env::var(ATTACH_MACHINE),
    ) else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    let answered = runtime.block_on(async {
        StorageClient::new(virtax_program::unix_channel(PathBuf::from(blocks)))
            .attach(AttachRequest {
                volume,
                r#as: "data".to_owned(),
                machine,
            })
            .await
    });
    let code = match answered {
        Ok(_) => ATTACHED,
        Err(status) if status.code() == tonic::Code::FailedPrecondition => {
            say(status.message());
            REFUSED_AS_ATTACHED
        }
        Err(status) => {
            say(&status.to_string());
            OTHERWISE
        }
    };
    std::process::exit(code);
}

/// Said past the test harness, which keeps what a test prints.
fn say(what: &str) {
    use std::io::Write as _;
    let mut out = std::io::stdout();
    let _ = writeln!(out, "said: {what}");
    let _ = out.flush();
}

/// Attaches `volume` from a process of its own, as a vmm of `machine` (none
/// for ""): how it went, and what it was told.
async fn attached_as(server: &Server, volume: &str, machine: &str) -> (Option<i32>, String) {
    let blocks = server.blocks();
    let (volume, machine) = (volume.to_owned(), machine.to_owned());
    let output = tokio::task::spawn_blocking(move || {
        helper("machines::helper_attach_as")
            .env(ATTACH_BLOCKS, blocks)
            .env(ATTACH_VOLUME, volume)
            .env(ATTACH_MACHINE, machine)
            .output()
            .expect("the helper runs")
    })
    .await
    .expect("the helper is waited for");
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .find_map(|line| line.strip_prefix("said: "))
            .unwrap_or_default()
            .to_owned(),
    )
}

async fn attach_here(server: &Server, volume: &str, machine: &str) {
    server
        .storage()
        .attach(AttachRequest {
            volume: volume.to_owned(),
            r#as: "data".to_owned(),
            machine: machine.to_owned(),
        })
        .await
        .expect("attached by this process");
}

/// Whether the volume's socket still serves this process.
fn served_here(server: &Server, volume: &str) -> bool {
    let socket = virtax_storage::vhost_socket(&server.blocks(), &volume.into());
    let Ok(mut own) = std::os::unix::net::UnixStream::connect(&socket) else {
        return false;
    };
    own.set_read_timeout(Some(Duration::from_millis(300)))
        .expect("a timeout");
    let mut byte = [0u8; 1];
    std::io::Read::read(&mut own, &mut byte).is_err()
}

#[tokio::test]
async fn a_volume_a_live_vmm_of_one_machine_has_is_refused_to_a_vmm_of_another_and_stays_served() {
    let server = Server::start().await;
    let worker = server.talk().await;
    let answering = tokio::spawn(answer_everything(worker, 1 << 20));
    attach_here(&server, "disk-d", "machine-1").await;
    let (code, said) = attached_as(&server, "disk-d", "machine-2").await;
    assert_eq!(code, Some(REFUSED_AS_ATTACHED), "refused: {said}");
    assert_eq!(
        said, "its disk disk-d is served here to machine machine-1, which still runs",
        "the words name the disk and the machine that has it"
    );
    assert!(
        served_here(&server, "disk-d"),
        "the vmm that has it is still served"
    );
    answering.abort();
    server.stop().await;
}

#[tokio::test]
async fn a_vmm_of_the_same_machine_started_again_takes_the_volume_as_before() {
    let server = Server::start().await;
    let worker = server.talk().await;
    let answering = tokio::spawn(answer_everything(worker, 1 << 20));
    attach_here(&server, "disk-d", "machine-1").await;
    let (code, said) = attached_as(&server, "disk-d", "machine-1").await;
    assert_eq!(code, Some(ATTACHED), "the same machine takes it: {said}");
    answering.abort();
    server.stop().await;
}

/// A worker being rolled: a vmm of the build before says no machine, and is
/// served as before, whatever machine has the volume; and one that has it
/// without having said its machine is taken from as before.
#[tokio::test]
async fn a_vmm_that_says_no_machine_takes_the_volume_as_before() {
    let server = Server::start().await;
    let worker = server.talk().await;
    let answering = tokio::spawn(answer_everything(worker, 1 << 20));
    attach_here(&server, "disk-d", "machine-1").await;
    let (code, said) = attached_as(&server, "disk-d", "").await;
    assert_eq!(code, Some(ATTACHED), "a vmm of the build before: {said}");
    attach_here(&server, "disk-e", "").await;
    let (code, said) = attached_as(&server, "disk-e", "machine-2").await;
    assert_eq!(
        code,
        Some(ATTACHED),
        "from a vmm of the build before: {said}"
    );
    answering.abort();
    server.stop().await;
}

/// A worker being rolled the other way: a storage server of the build before
/// reads this build's attach as its own, the machine left out.
#[test]
fn a_storage_server_of_the_build_before_reads_this_builds_attach() {
    #[derive(Clone, PartialEq, prost::Message)]
    struct AttachRequestBefore {
        #[prost(string, tag = "1")]
        volume: String,
        #[prost(string, tag = "2")]
        r#as: String,
    }
    let now = AttachRequest {
        volume: "disk-d".to_owned(),
        r#as: "data".to_owned(),
        machine: "machine-1".to_owned(),
    };
    let before = <AttachRequestBefore as prost::Message>::decode(
        prost::Message::encode_to_vec(&now).as_slice(),
    )
    .expect("read by the build before");
    assert_eq!(
        before,
        AttachRequestBefore {
            volume: "disk-d".to_owned(),
            r#as: "data".to_owned(),
        }
    );
}

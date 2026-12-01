use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::{Output, Stdio};

use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::codegen::BoxStream;
use tonic::{Code, Request, Response, Status, Streaming, async_trait};
use virtax_cluster::proto::{Placed, Wanted};
use virtax_control_api::fs as f;
use virtax_control_api::inside as i;
use virtax_control_api::machine as m;
use virtax_machine::proto as model;

const CLI: &str = env!("CARGO_BIN_EXE_vx");

fn no_such_machine(machine: &str) -> Status {
    virtax_program::failure(
        Code::NotFound,
        "no such machine",
        "virtax.machine.NoSuchMachine",
        &model::NoSuchMachine {
            machine: machine.to_owned(),
        },
    )
}

fn placed() -> Placed {
    Placed {
        id: "m-1".to_owned(),
        name: "web".to_owned(),
        shape: Some(model::Shape {
            cpus: 2,
            memory: 2 << 30,
            most: Some(model::Most {
                cpus: 4,
                memory: 4 << 30,
            }),
            kind: model::Kind::Oci.into(),
            devices: vec![
                model::Device {
                    kind: Some(model::device::Kind::Block(model::BlockDevice {
                        name: "boot".to_owned(),
                        disk: "d-1".to_owned(),
                        mount_at: None,
                    })),
                },
                model::Device {
                    kind: Some(model::device::Kind::Net(model::NetDevice {
                        name: "eth0".to_owned(),
                        network: "n-1".to_owned(),
                        address: Some("10.0.0.2".to_owned()),
                        egress: Some(model::Egress {
                            egress: Some(model::egress::Egress::Everything(false)),
                        }),
                    })),
                },
            ],
        }),
        inside: Some(model::Inside {
            run: Some(model::Run {
                command: vec!["nginx".to_owned()],
                args: vec!["-g".to_owned(), "daemon off;".to_owned()],
                workdir: None,
                user: Some("www".to_owned()),
                when_it_ends: Some(model::WhenItEnds::Restart.into()),
            }),
            environment: Some(model::Environment {
                env: HashMap::from([(
                    "PORT".to_owned(),
                    model::EnvValue {
                        env_value: Some(model::env_value::EnvValue::Value("80".to_owned())),
                    },
                )]),
                env_from: Vec::new(),
                files: Vec::new(),
            }),
            services: Vec::new(),
        }),
        ended: None,
        idle: Some(model::Idle {
            pause_after: Some(600),
            hibernate_after: None,
            wake_on_connection: Some(true),
        }),
        on: Some("worker-1".to_owned()),
        phase: model::Phase::Stopped.into(),
        wanted: model::Phase::Running.into(),
        labels: HashMap::from([("team".to_owned(), "web".to_owned())]),
        tags: Vec::new(),
        made: None,
    }
}

fn entry(name: &str, kind: f::EntryType, size: u64) -> f::Entry {
    f::Entry {
        name: name.as_bytes().to_vec(),
        path: format!("/srv/{name}").into_bytes(),
        r#type: kind.into(),
        target: Some(kind.into()),
        size,
        mode: 0o644,
        modified: Some(prost_types::Timestamp {
            seconds: 1_796_083_200,
            nanos: 0,
        }),
        uid: 0,
        gid: 0,
        symlink: None,
    }
}

struct Fake;

#[async_trait]
impl m::machine_server::Machine for Fake {
    async fn get(&self, request: Request<m::GetRequest>) -> Result<Response<Placed>, Status> {
        let machine = request.into_inner().machine;
        if machine == "m-1" {
            Ok(Response::new(placed()))
        } else {
            Err(no_such_machine(&machine))
        }
    }

    async fn list(
        &self,
        request: Request<m::ListRequest>,
    ) -> Result<Response<m::ListAnswer>, Status> {
        let machines = match request.into_inner().phase {
            Some(_) => Vec::new(),
            None => vec![placed()],
        };
        Ok(Response::new(m::ListAnswer { machines }))
    }

    async fn start(&self, request: Request<m::StartRequest>) -> Result<Response<Wanted>, Status> {
        Ok(Response::new(Wanted {
            machine: request.into_inner().machine,
            wanted: model::Phase::Running.into(),
        }))
    }
}

fn written(written: i::written::Written) -> Result<i::Written, Status> {
    Ok(i::Written {
        written: Some(written),
    })
}

#[async_trait]
impl i::inside_server::Inside for Fake {
    async fn exec(
        &self,
        request: Request<Streaming<i::ExecRequest>>,
    ) -> Result<Response<BoxStream<i::Written>>, Status> {
        let mut typed = request.into_inner();
        let Some(i::ExecRequest {
            request: Some(i::exec_request::Request::Start(start)),
        }) = typed.message().await?
        else {
            return Err(Status::invalid_argument("start first"));
        };
        let command = start.exec.map(|exec| exec.command).unwrap_or_default();
        let (sender, receiver) = tokio::sync::mpsc::channel(4);
        tokio::spawn(async move {
            let mut input = Vec::new();
            while let Ok(Some(message)) = typed.message().await {
                match message.request {
                    Some(i::exec_request::Request::Typed(i::Typed {
                        typed: Some(i::typed::Typed::Bytes(bytes)),
                    })) => input.extend(bytes),
                    Some(i::exec_request::Request::Typed(i::Typed {
                        typed: Some(i::typed::Typed::End(_)),
                    })) => break,
                    _ => {}
                }
            }
            let mut output = command.join(" ").into_bytes();
            output.push(b':');
            output.extend(input);
            for answer in [
                written(i::written::Written::Output(output)),
                written(i::written::Written::Errors(b"oops".to_vec())),
                written(i::written::Written::Exited(i::Exited {
                    exited: Some(i::exited::Exited::Code(3)),
                })),
            ] {
                let _ = sender.send(answer).await;
            }
        });
        Ok(Response::new(Box::pin(
            tokio_stream::wrappers::ReceiverStream::new(receiver),
        )))
    }

    async fn logs(
        &self,
        _: Request<i::LogsRequest>,
    ) -> Result<Response<BoxStream<i::Line>>, Status> {
        let line = |stream: i::line::Stream, line: &str| {
            Ok(i::Line {
                at: None,
                stream: stream.into(),
                line: line.to_owned(),
            })
        };
        let answers = vec![
            line(i::line::Stream::Output, "listening"),
            line(i::line::Stream::Errors, "warning"),
        ];
        Ok(Response::new(Box::pin(tokio_stream::iter(answers))))
    }

    async fn tunnel(
        &self,
        request: Request<Streaming<i::TunnelRequest>>,
    ) -> Result<Response<BoxStream<i::Chunk>>, Status> {
        let mut sent = request.into_inner();
        let (sender, receiver) = tokio::sync::mpsc::channel(4);
        tokio::spawn(async move {
            while let Ok(Some(message)) = sent.message().await {
                if let Some(i::tunnel_request::Request::Chunk(chunk)) = message.request {
                    let bytes = chunk.bytes.to_ascii_uppercase();
                    let _ = sender.send(Ok(i::Chunk { bytes })).await;
                }
            }
        });
        Ok(Response::new(Box::pin(
            tokio_stream::wrappers::ReceiverStream::new(receiver),
        )))
    }
}

fn read(read: f::read::Read) -> Result<f::Read, Status> {
    Ok(f::Read { read: Some(read) })
}

#[async_trait]
impl f::fs_server::Fs for Fake {
    async fn read(
        &self,
        request: Request<f::ReadRequest>,
    ) -> Result<Response<BoxStream<f::Read>>, Status> {
        let short = request.into_inner().path == b"short.txt";
        let mut answers = vec![
            read(f::read::Read::Entry(entry(
                "hello.txt",
                f::EntryType::File,
                11,
            ))),
            read(f::read::Read::Bytes(b"hello ".to_vec())),
        ];
        if !short {
            answers.push(read(f::read::Read::Bytes(b"world".to_vec())));
            answers.push(read(f::read::Read::End(f::End { sent: 11 })));
        }
        Ok(Response::new(Box::pin(tokio_stream::iter(answers))))
    }

    async fn list(
        &self,
        _: Request<f::ListRequest>,
    ) -> Result<Response<BoxStream<f::Entry>>, Status> {
        let answers = vec![
            Ok(entry("b.txt", f::EntryType::File, 2048)),
            Ok(entry("a", f::EntryType::Directory, 4096)),
        ];
        Ok(Response::new(Box::pin(tokio_stream::iter(answers))))
    }
}

async fn serve(last: u8) -> Ipv4Addr {
    let address = Ipv4Addr::new(127, 77, 0, last);
    let listener = TcpListener::bind(SocketAddr::from((address, 7400)))
        .await
        .expect("a loopback address to listen on");
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(m::machine_server::MachineServer::new(Fake))
            .add_service(i::inside_server::InsideServer::new(Fake))
            .add_service(f::fs_server::FsServer::new(Fake))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
    address
}

fn home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("vx-machine-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&home).expect("a home for vx");
    home
}

async fn vx(api: Ipv4Addr, words: &[&str], input: &[u8]) -> Output {
    let mut child = Command::new(CLI)
        .args(words)
        .env("VIRTAX_API", api.to_string())
        .env("VIRTAX_API_KEY", "secret")
        .env("HOME", home("home"))
        .env_remove("NO_COLOR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("vx to start");
    let mut stdin = child.stdin.take().expect("vx's standard input");
    stdin.write_all(input).await.expect("vx to read its input");
    drop(stdin);
    child.wait_with_output().await.expect("vx to end")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).expect("text")
}

fn offline(words: &[&str]) -> Output {
    std::process::Command::new(CLI)
        .args(words)
        .env_remove("VIRTAX_API")
        .env_remove("VIRTAX_API_KEY")
        .env("HOME", home("offline"))
        .stdin(Stdio::null())
        .output()
        .expect("vx to run")
}

#[test]
fn the_group_lists_its_commands() {
    let output = offline(&["machine", "--help"]);
    assert!(output.status.success());
    let usage = text(&output.stdout);
    for command in [
        "create",
        "get",
        "list",
        "update",
        "remove",
        "start",
        "stop",
        "pause",
        "resume",
        "hibernate",
        "wake",
        "idle",
        "capture",
        "move",
        "resize",
        "plug",
        "unplug",
        "egress",
        "console",
        "exec",
        "logs",
        "tunnel",
        "fs",
        "call",
        "env",
        "services",
    ] {
        assert!(usage.contains(&format!("  {command} ")), "{command}");
    }
    let fs = text(&offline(&["machine", "fs", "--help"]).stdout);
    for command in [
        "read", "write", "stat", "list", "mkdir", "remove", "rename", "realpath",
    ] {
        assert!(fs.contains(&format!("  {command} ")), "{command}");
    }
}

#[test]
fn a_command_says_its_words() {
    let usage = text(&offline(&["machine", "exec", "--help"]).stdout);
    assert!(usage.contains("--no-terminal"));
    assert!(
        usage.contains("the command and its arguments; put -- before them when one starts with -")
    );
    let usage = text(&offline(&["machine", "create", "--help"]).stdout);
    assert!(usage.contains("restart-on-failure"));
    assert!(usage.contains("--wake-on-connection"));
}

#[test]
fn a_machine_from_a_point_takes_no_size() {
    let output = offline(&["machine", "create", "d-1", "--point", "p-1", "--cpus", "2"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        text(&output.stderr),
        "error: a machine made from a point takes its kind, its size and what it runs from the point\n  flag: --cpus\n"
    );
}

#[test]
fn an_efi_machine_runs_nothing_of_virtax() {
    let output = offline(&["machine", "create", "d-1", "--kind", "efi", "--", "-x"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("  flag: -x\n"));
}

#[test]
fn egress_takes_exactly_one() {
    let output = offline(&["machine", "egress", "m-1", "eth0", "--all", "--none"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        text(&output.stderr),
        "error: give exactly one of --all, --none and --rule\n"
    );
}

#[test]
fn exec_without_a_command_exits_125() {
    let output = offline(&["machine", "exec", "m-1"]);
    assert_eq!(output.status.code(), Some(125));
    assert_eq!(text(&output.stderr), "error: give the command to run\n");
}

#[test]
fn an_unknown_flag_calls_nothing() {
    let output = offline(&["machine", "stop", "m-1", "--soon"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).starts_with("error: "));
}

#[test]
fn a_config_must_be_json() {
    let output = offline(&["machine", "services", "m-1", "web", "--config", "web={"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("is not JSON"));
}

#[tokio::test(flavor = "multi_thread")]
async fn get_shows_a_machine() {
    let api = serve(1).await;
    let output = vx(api, &["machine", "get", "m-1"], b"").await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "          ID: m-1
        Name: web
        Kind: oci
       Phase: stopped → running
      Worker: worker-1
  Processors: 2 of at most 4
      Memory: 2 GiB of at most 4 GiB
     Devices: boot  block  d-1
              eth0  net  n-1  10.0.0.2  out: nothing
     Command: nginx -g daemon off;
        User: www
When it ends: restart
   Variables: PORT=80
        Idle: pause after 10m, wake on a connection
      Labels: team=web

"
    );
    let output = vx(api, &["machine", "get", "m-1", "--json"], b"").await;
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["id"], "m-1");
    assert_eq!(json["wanted"], "PHASE_RUNNING");
    assert_eq!(json["shape"]["most"]["cpus"], 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_machine_is_missing() {
    let api = serve(2).await;
    let output = vx(api, &["machine", "get", "m-9"], b"").await;
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(
        text(&output.stderr),
        "error: no such machine\n  machine: m-9\n"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn list_and_start() {
    let api = serve(3).await;
    let output = vx(api, &["machine", "list"], b"").await;
    assert_eq!(
        text(&output.stdout),
        "ID   NAME  KIND  PHASE              CPUS  MEMORY  WORKER\nm-1  web   oci   stopped → running  2     2 GiB   worker-1\n"
    );
    let output = vx(api, &["machine", "list", "--phase", "paused"], b"").await;
    assert_eq!(text(&output.stdout), "No machines.\n");
    let output = vx(api, &["machine", "start", "m-1"], b"").await;
    assert_eq!(text(&output.stdout), "The machine m-1 will be running.\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn exec_passes_bytes_and_exits_as_the_command() {
    let api = serve(4).await;
    let output = vx(
        api,
        &["machine", "exec", "m-1", "--", "cat", "-n"],
        b"typed",
    )
    .await;
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(text(&output.stdout), "cat -n:typed");
    assert_eq!(text(&output.stderr), "oops");
    let output = vx(api, &["machine", "exec", "m-1", "--json", "true"], b"").await;
    assert_eq!(output.status.code(), Some(3));
    let lines: Vec<serde_json::Value> = text(&output.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[1]["errors"], "b29wcw==");
    assert_eq!(lines[2]["exited"]["code"], 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn fs_reads_lists_and_saves() {
    let api = serve(5).await;
    let output = vx(api, &["machine", "fs", "read", "m-1", "hello.txt"], b"").await;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(text(&output.stdout), "hello world");
    let directory = home("saved");
    let to = directory.to_str().unwrap();
    let output = vx(
        api,
        &["machine", "fs", "read", "m-1", "hello.txt", "--output", to],
        b"",
    )
    .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        format!("Saved 11 B of hello.txt in the machine m-1 to {to}.\n")
    );
    assert_eq!(
        std::fs::read(directory.join("hello.txt")).unwrap(),
        b"hello world"
    );
    let cut = directory.join("cut.txt");
    let output = vx(
        api,
        &[
            "machine",
            "fs",
            "read",
            "m-1",
            "short.txt",
            "--output",
            cut.to_str().unwrap(),
        ],
        b"",
    )
    .await;
    assert_eq!(output.status.code(), Some(7));
    assert!(!cut.exists());
    let output = vx(api, &["machine", "fs", "list", "m-1", "/srv"], b"").await;
    assert_eq!(
        text(&output.stdout),
        "NAME   TYPE       SIZE   MODE  MODIFIED\na      directory  4 KiB  0644  2026-12-01 00:00:00Z\nb.txt  file       2 KiB  0644  2026-12-01 00:00:00Z\n"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn logs_and_a_tunnel_on_standard_streams() {
    let api = serve(6).await;
    let output = vx(api, &["machine", "logs", "m-1"], b"").await;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(text(&output.stdout), "listening\n");
    assert_eq!(text(&output.stderr), "warning\n");
    let output = vx(api, &["machine", "tunnel", "m-1", "22"], b"ssh-2.0").await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "SSH-2.0");
}

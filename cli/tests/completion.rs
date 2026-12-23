use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use tonic::{Request, Response, Status, async_trait};
use virtax_control_api::disk::disk_server::{Disk, DiskServer};
use virtax_control_api::machine::machine_server::{Machine, MachineServer};
use virtax_control_api::secret::secret_server::{Secret, SecretServer};

const CLI: &str = env!("CARGO_BIN_EXE_vx");

enum Shell {
    Bash,
    Zsh,
    Fish,
    Powershell,
}

struct Api {
    at: Option<Ipv4Addr>,
}

impl Api {
    fn none() -> Self {
        Self { at: None }
    }

    fn at(at: Ipv4Addr) -> Self {
        Self { at: Some(at) }
    }
}

fn complete(shell: Shell, api: &Api, words: &[&str]) -> Output {
    let mut command = Command::new(CLI);
    let passed = match shell {
        Shell::Powershell => words.strip_suffix(&[""]).unwrap_or(words),
        _ => words,
    };
    command
        .arg("--")
        .arg("vx")
        .args(passed)
        .env_remove("VIRTAX_API")
        .env_remove("VIRTAX_API_KEY")
        .env_remove("XDG_CONFIG_HOME")
        .env("HOME", std::env::temp_dir().join("vx-completion-tests"))
        .env(
            "LOCALAPPDATA",
            std::env::temp_dir().join("vx-completion-tests"),
        );
    match shell {
        Shell::Bash => command
            .env("VX_COMPLETE", "bash")
            .env("_CLAP_COMPLETE_INDEX", words.len().to_string())
            .env("_CLAP_IFS", "\n"),
        Shell::Zsh => command
            .env("VX_COMPLETE", "zsh")
            .env("_CLAP_COMPLETE_INDEX", words.len().to_string())
            .env("_CLAP_IFS", "\n"),
        Shell::Fish => command.env("VX_COMPLETE", "fish"),
        Shell::Powershell => command
            .env("VX_COMPLETE", "powershell")
            .env("_CLAP_COMPLETE_INDEX", words.len().to_string()),
    };
    if let Some(at) = api.at {
        command
            .env("VIRTAX_API", at.to_string())
            .env("VIRTAX_API_KEY", "key");
    }
    command.output().expect("vx runs")
}

fn offered(shell: Shell, api: &Api, words: &[&str]) -> Vec<String> {
    let output = complete(shell, api, words);
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    String::from_utf8(output.stdout)
        .expect("text")
        .lines()
        .map(str::to_owned)
        .collect()
}

fn values(lines: Vec<String>) -> Vec<String> {
    lines
        .into_iter()
        .filter(|line| !line.starts_with("--"))
        .collect()
}

#[test]
fn completes_a_group() {
    assert_eq!(offered(Shell::Bash, &Api::none(), &["mach"]), ["machine"]);
}

#[test]
fn shows_help_lines_beside_groups_and_commands() {
    assert_eq!(offered(Shell::Zsh, &Api::none(), &["dis"]), ["disk:Disks"]);
    let commands = offered(Shell::Fish, &Api::none(), &["completion", "--h"]);
    assert_eq!(commands, ["--help\tprint the usage"]);
}

#[test]
fn completes_the_given_words() {
    assert_eq!(
        offered(Shell::Fish, &Api::none(), &["completion", ""]),
        ["bash", "zsh", "fish", "powershell"]
    );
}

#[test]
fn completes_flags_once_a_dash_is_typed() {
    let flags = offered(Shell::Fish, &Api::none(), &["completion", "--"]);
    assert!(flags.iter().any(|flag| flag.starts_with("--json\t")));
}

#[test]
fn completes_nothing_after_a_lone_double_dash() {
    assert!(offered(Shell::Fish, &Api::none(), &["completion", "--", ""]).is_empty());
    assert!(offered(Shell::Bash, &Api::none(), &["--", "mach"]).is_empty());
}

#[test]
fn prints_the_script_its_completion_reads() {
    for shell in ["bash", "zsh", "fish", "powershell"] {
        let printed = Command::new(CLI)
            .args(["completion", shell])
            .output()
            .expect("vx runs");
        assert!(printed.status.success());
        let registered = Command::new(CLI)
            .env("VX_COMPLETE", shell)
            .output()
            .expect("vx runs");
        assert_eq!(printed.stdout, registered.stdout, "{shell}");
        let script = String::from_utf8(printed.stdout).expect("text");
        assert!(script.contains("VX_COMPLETE"), "{shell}");
    }
}

#[test]
fn prints_the_script_as_json() {
    let printed = Command::new(CLI)
        .args(["completion", "fish", "--json"])
        .output()
        .expect("vx runs");
    let answer: serde_json::Value = serde_json::from_slice(&printed.stdout).expect("json");
    assert_eq!(answer["shell"], "fish");
    assert!(
        answer["script"]
            .as_str()
            .expect("a script")
            .starts_with("complete ")
    );
}

#[test]
fn says_how_to_turn_completion_on() {
    let help = Command::new(CLI)
        .args(["completion", "--help"])
        .output()
        .expect("vx runs");
    let help = String::from_utf8(help.stdout).expect("text");
    for line in [
        "source <(vx completion bash)",
        "source <(vx completion zsh)",
        "vx completion fish | source",
        "vx completion powershell | Out-String | Invoke-Expression",
        "bash, zsh, fish or powershell",
    ] {
        assert!(help.contains(line), "{line}");
    }
}

#[test]
fn an_unknown_shell_is_unreadable() {
    let output = Command::new(CLI)
        .args(["completion", "tcsh"])
        .output()
        .expect("vx runs");
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).starts_with("error: "));
}

#[test]
fn offers_no_things_when_no_api_is_known() {
    let started = Instant::now();
    assert!(values(offered(Shell::Fish, &Api::none(), &["disk", "get", ""])).is_empty());
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn gives_up_on_an_api_that_does_not_answer_within_a_second() {
    let started = Instant::now();
    let silent = Api::at(Ipv4Addr::new(10, 255, 255, 1));
    assert!(values(offered(Shell::Fish, &silent, &["disk", "get", ""])).is_empty());
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn offers_nothing_when_the_api_is_not_there() {
    let closed = Api::at(Ipv4Addr::new(127, 41, 0, 9));
    assert!(values(offered(Shell::Fish, &closed, &["disk", "get", ""])).is_empty());
}

fn disk(
    id: &str,
    name: &str,
    size: u64,
    labels: &[(&str, &str)],
    tags: &[&str],
) -> virtax_machine::proto::Disk {
    virtax_machine::proto::Disk {
        id: id.to_owned(),
        name: name.to_owned(),
        size,
        ready: true,
        labels: labels
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect(),
        tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
        ..Default::default()
    }
}

struct Disks;

#[async_trait]
impl Disk for Disks {
    async fn list(
        &self,
        _: Request<virtax_control_api::disk::ListRequest>,
    ) -> Result<Response<virtax_control_api::disk::ListAnswer>, Status> {
        Ok(Response::new(virtax_control_api::disk::ListAnswer {
            disks: vec![
                disk("d-7f3a", "data", 20 << 30, &[("env", "prod")], &["fast"]),
                disk(
                    "d-91bc",
                    "logs",
                    512 << 20,
                    &[("env", "test"), ("team", "core")],
                    &["slow"],
                ),
                disk("d-a002", "", 1 << 30, &[], &[]),
            ],
        }))
    }
}

struct Secrets;

#[async_trait]
impl Secret for Secrets {
    async fn list_stores(
        &self,
        _: Request<virtax_control_api::secret::ListStoresRequest>,
    ) -> Result<Response<virtax_control_api::secret::ListStoresAnswer>, Status> {
        Ok(Response::new(
            virtax_control_api::secret::ListStoresAnswer {
                stores: vec![virtax_machine::proto::SecretStore {
                    id: "s-12ab".to_owned(),
                    name: "registry".to_owned(),
                    secrets: vec!["password".to_owned(), "token".to_owned()],
                    labels: HashMap::new(),
                    ..Default::default()
                }],
            },
        ))
    }

    async fn get_store(
        &self,
        request: Request<virtax_control_api::secret::GetStoreRequest>,
    ) -> Result<Response<virtax_machine::proto::SecretStore>, Status> {
        if request.get_ref().store != "s-12ab" {
            return Err(Status::not_found("no such store"));
        }
        Ok(Response::new(virtax_machine::proto::SecretStore {
            id: "s-12ab".to_owned(),
            secrets: vec!["password".to_owned(), "token".to_owned()],
            ..Default::default()
        }))
    }
}

fn placed() -> virtax_cluster_proto::Placed {
    use virtax_machine::proto::{BlockDevice, Device, NetDevice, Phase, Shape, device};
    let net = |name: &str| Device {
        kind: Some(device::Kind::Net(NetDevice {
            name: name.to_owned(),
            network: "n-1".to_owned(),
            ..Default::default()
        })),
    };
    let block = Device {
        kind: Some(device::Kind::Block(BlockDevice {
            name: "data".to_owned(),
            disk: "d-7f3a".to_owned(),
            mount_at: None,
        })),
    };
    virtax_cluster_proto::Placed {
        id: "m-5e21".to_owned(),
        name: "web".to_owned(),
        phase: Phase::Running.into(),
        shape: Some(Shape {
            devices: vec![net("eth0"), net("eth1"), block],
            ..Default::default()
        }),
        ..Default::default()
    }
}

struct Machines;

#[async_trait]
impl Machine for Machines {
    async fn list(
        &self,
        _: Request<virtax_control_api::machine::ListRequest>,
    ) -> Result<Response<virtax_control_api::machine::ListAnswer>, Status> {
        Ok(Response::new(virtax_control_api::machine::ListAnswer {
            machines: vec![
                placed(),
                virtax_cluster_proto::Placed {
                    id: "x-hostile".to_owned(),
                    name: "evil\x1b]0;owned\x07".to_owned(),
                    ..placed()
                },
            ],
        }))
    }

    async fn get(
        &self,
        request: Request<virtax_control_api::machine::GetRequest>,
    ) -> Result<Response<virtax_cluster_proto::Placed>, Status> {
        if request.get_ref().machine != "m-5e21" {
            return Err(Status::not_found("no such machine"));
        }
        Ok(Response::new(placed()))
    }
}

fn serve(at: Ipv4Addr) -> std::thread::JoinHandle<()> {
    let (ready, serving) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        runtime.block_on(async move {
            let listener =
                tokio::net::TcpListener::bind(SocketAddr::from((at, virtax_control_api::PORT)))
                    .await
                    .expect("the fake API binds");
            ready.send(()).expect("the test waits");
            tonic::transport::Server::builder()
                .add_service(DiskServer::new(Disks))
                .add_service(SecretServer::new(Secrets))
                .add_service(MachineServer::new(Machines))
                .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
                .await
                .expect("the fake API serves");
        });
    });
    serving.recv().expect("the fake API starts");
    handle
}

fn fake(last: u8) -> Api {
    let at = Ipv4Addr::new(127, 41, 1, last);
    let _ = serve(at);
    Api::at(at)
}

#[test]
fn offers_each_thing_with_what_is_beside_it() {
    let api = fake(1);
    assert_eq!(
        values(offered(Shell::Fish, &api, &["disk", "get", ""])),
        [
            "d-7f3a\tdata, 20 GiB",
            "d-91bc\tlogs, 512 MiB",
            "d-a002\t1 GiB"
        ]
    );
    assert_eq!(
        values(offered(Shell::Zsh, &api, &["disk", "get", "d-9"])),
        ["d-91bc:logs, 512 MiB"]
    );
}

#[test]
fn what_is_beside_a_thing_is_offered_inert() {
    let api = fake(9);
    assert_eq!(
        offered(Shell::Fish, &api, &["machine", "get", "x-"]),
        ["x-hostile\tevil\\x1b]0;owned\\x07, oci, running"]
    );
}

#[test]
fn a_part_of_a_name_completes_to_the_id() {
    let api = fake(2);
    assert_eq!(
        values(offered(Shell::Bash, &api, &["disk", "get", "ata"])),
        ["d-7f3a"]
    );
}

#[test]
fn names_tags_and_labels_complete_to_those_in_use() {
    let api = fake(3);
    assert_eq!(
        offered(Shell::Bash, &api, &["disk", "list", "--name", ""]),
        ["data", "logs"]
    );
    assert_eq!(
        offered(Shell::Bash, &api, &["disk", "list", "--tag", "f"]),
        ["fast"]
    );
    assert_eq!(
        offered(Shell::Bash, &api, &["disk", "list", "--label", ""]),
        ["env=", "team="]
    );
    assert_eq!(
        offered(Shell::Bash, &api, &["disk", "list", "--label", "env="]),
        ["env=prod", "env=test"]
    );
}

#[test]
fn a_secret_completes_its_store_then_its_name() {
    let api = fake(4);
    let words = ["disk", "from-image", "nginx", "--password"];
    let store = [&words[..], &["reg"]].concat();
    assert_eq!(offered(Shell::Fish, &api, &store), ["s-12ab/\tregistry"]);
    let secret = [&words[..], &["s-12ab/t"]].concat();
    assert_eq!(offered(Shell::Fish, &api, &secret), ["s-12ab/token"]);
}

#[test]
fn a_port_of_a_net_completes_the_machine_then_its_nets() {
    let api = fake(5);
    assert_eq!(
        offered(Shell::Fish, &api, &["port", "route", "p-1", "--to", "we"]),
        ["m-5e21:\tweb, oci, running"]
    );
    assert_eq!(
        offered(
            Shell::Fish,
            &api,
            &["port", "route", "p-1", "--to", "m-5e21:"]
        ),
        ["m-5e21:eth0:", "m-5e21:eth1:"]
    );
    assert!(
        offered(
            Shell::Fish,
            &api,
            &["port", "route", "p-1", "--to", "m-5e21:eth0:"]
        )
        .is_empty()
    );
}

#[test]
fn a_port_of_a_machine_completes_the_machine() {
    let api = fake(6);
    assert_eq!(
        values(offered(
            Shell::Zsh,
            &api,
            &["host", "create", "app.example.com", "--to", "m-"]
        )),
        ["m-5e21\\::web, oci, running"]
    );
}

#[test]
fn powershell_is_offered_each_word_with_what_is_beside_it() {
    assert_eq!(
        offered(Shell::Powershell, &Api::none(), &["dis"]),
        ["disk\tDisks"]
    );
    assert_eq!(
        offered(Shell::Powershell, &Api::none(), &["completion", "--h"]),
        ["--help\tprint the usage"]
    );
    assert_eq!(
        offered(Shell::Powershell, &Api::none(), &["completion", ""]),
        ["bash", "zsh", "fish", "powershell"]
    );
    assert!(offered(Shell::Powershell, &Api::none(), &["--", "mach"]).is_empty());
}

#[test]
fn powershell_completes_the_parts_of_a_word_whole() {
    let api = fake(7);
    let completes = |words: &[&str]| values(offered(Shell::Powershell, &api, words));
    assert_eq!(
        completes(&["disk", "get", ""]),
        [
            "d-7f3a\tdata, 20 GiB",
            "d-91bc\tlogs, 512 MiB",
            "d-a002\t1 GiB"
        ]
    );
    assert_eq!(
        completes(&["disk", "list", "--label", "env="]),
        ["env=prod", "env=test"]
    );
    assert_eq!(
        completes(&["machine", "create", "--block", "data=d-9"]),
        ["data=d-91bc\tlogs, 512 MiB"]
    );
    assert_eq!(
        completes(&["port", "route", "p-1", "--to", "m-5e21:"]),
        ["m-5e21:eth0:", "m-5e21:eth1:"]
    );
    assert_eq!(
        completes(&["disk", "from-image", "nginx", "--password", "s-12ab/t"]),
        ["s-12ab/token"]
    );
}

/// The script PowerShell reads, run in each PowerShell here, asked through TabExpansion2 as a key would ask it. Windows
/// has both; elsewhere pwsh is tried when there is one.
#[test]
fn each_powershell_completes_through_the_script() {
    let shells: Vec<&str> = ["pwsh", "powershell"]
        .into_iter()
        .filter(|shell| cfg!(windows) || *shell == "pwsh")
        .filter(|shell| cfg!(windows) || Command::new(shell).arg("-Version").output().is_ok())
        .collect();
    let api = fake(8);
    let Some(at) = api.at else { unreachable!() };
    let lines = [
        ("vx mach", "machine{Machines, and what reaches inside them}"),
        (
            "vx machine list --jso",
            "--json{print the answer as JSON in place of the view}",
        ),
        ("vx completion p", "powershell{powershell}"),
        ("vx disk get d-9", "d-91bc{logs, 512 MiB}"),
        ("vx disk list --label env=p", "env=prod{env=prod}"),
        (
            "vx machine create --block data=d-7",
            "data=d-7f3a{data, 20 GiB}",
        ),
        (
            "vx port route p-1 --to m-5e21:eth1",
            "m-5e21:eth1:{m-5e21:eth1:}",
        ),
        (
            "vx disk from-image nginx --password s-12ab/t",
            "s-12ab/token{s-12ab/token}",
        ),
        ("vx disk get '' ; vx completion f", "fish{fish}"),
    ];
    let mut script = String::from(
        "$ErrorActionPreference = 'Stop'\n& $env:VX_UNDER_TEST completion powershell | Out-String | Invoke-Expression\n",
    );
    for (line, _) in lines {
        script.push_str(&format!(
            "$found = TabExpansion2 -inputScript '{quoted}' -cursorColumn {}\n\
             ($found.CompletionMatches | ForEach-Object {{ $_.CompletionText + '{{' + $_.ToolTip + '}}' }}) -join ' '\n",
            line.len(),
            quoted = line.replace('\'', "''"),
        ));
    }
    let home = std::env::temp_dir().join("vx-completion-tests");
    std::fs::create_dir_all(&home).expect("a home");
    let file = home.join("completes.ps1");
    std::fs::write(&file, &script).expect("the script is written");
    for shell in shells {
        let run = Command::new(shell)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(&file)
            .env("VX_UNDER_TEST", CLI)
            .env("PATH", path_with_vx())
            .env("VIRTAX_API", at.to_string())
            .env("VIRTAX_API_KEY", "key")
            .env_remove("XDG_CONFIG_HOME")
            .env("HOME", &home)
            .env("LOCALAPPDATA", &home)
            .output()
            .expect("the shell runs");
        let stdout = String::from_utf8_lossy(&run.stdout);
        assert!(
            run.status.success(),
            "{shell}: {stdout}{}",
            String::from_utf8_lossy(&run.stderr)
        );
        let got: Vec<&str> = stdout.lines().filter(|line| !line.is_empty()).collect();
        let wanted: Vec<&str> = lines.iter().map(|(_, wanted)| *wanted).collect();
        assert_eq!(got, wanted, "{shell}");
    }
}

fn path_with_vx() -> std::ffi::OsString {
    let here = std::path::Path::new(CLI).parent().expect("vx's directory");
    let mut paths = vec![here.to_path_buf()];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    std::env::join_paths(paths).expect("a path")
}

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
        "eval \"$(vx completion bash)\"",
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

/// Each tag a listing of disks was asked to match, as the fake received it.
static MATCHED_TAGS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

#[async_trait]
impl Disk for Disks {
    async fn list(
        &self,
        request: Request<virtax_control_api::disk::ListRequest>,
    ) -> Result<Response<virtax_control_api::disk::ListAnswer>, Status> {
        if let Some(matching) = &request.get_ref().matching {
            MATCHED_TAGS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend(matching.tags.iter().cloned());
        }
        Ok(Response::new(virtax_control_api::disk::ListAnswer {
            disks: vec![
                disk(
                    "d-7f3a",
                    "data",
                    20 << 30,
                    &[("env", "prod"), ("team", "h:~root")],
                    &["fast"],
                ),
                disk(
                    "d-91bc",
                    "logs",
                    512 << 20,
                    &[("env", "test"), ("team", "core")],
                    &["slow"],
                ),
                disk(
                    "d-a002",
                    "",
                    1 << 30,
                    &[("team", "a b;c")],
                    &[
                        "x*",
                        "q;touch made-by-semicolon",
                        "k$(touch made-by-substitution)",
                        "j b",
                        "~nobody",
                        "r=~root",
                        "n\nline",
                        "v\u{b}split",
                        "w\u{2019};New-Item made-by-a-quote;\u{2019}",
                        "--%",
                    ],
                ),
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

/// A word that holds a control character is never offered: a newline in it would end the line, the separator between
/// answers would make it two.
#[test]
fn a_word_with_a_control_character_in_it_is_never_offered() {
    let api = fake(12);
    for shell in [Shell::Bash, Shell::Zsh, Shell::Fish, Shell::Powershell] {
        assert!(offered(shell, &api, &["disk", "list", "--tag", "n"]).is_empty());
    }
    assert!(offered(Shell::Bash, &api, &["disk", "list", "--tag", "v"]).is_empty());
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
            "vx disk list --label=env=p",
            "--label=env=prod{--label=env=prod}",
        ),
        (
            "vx machine create --block data=d-7",
            "data=d-7f3a{data, 20 GiB}",
        ),
        (
            "vx port route p-1 --to m-5e21:eth1",
            "m-5e21:eth1:{m-5e21:eth1:}",
        ),
        (
            "vx port route p-1 --to m-5e21:",
            "m-5e21:eth0:{m-5e21:eth0:} m-5e21:eth1:{m-5e21:eth1:}",
        ),
        (
            "vx disk from-image nginx --password s-12ab/t",
            "s-12ab/token{s-12ab/token}",
        ),
        ("vx disk get '' ; vx completion f", "fish{fish}"),
        // A value that holds anything but plain characters is one single-quoted word, each single quote in it doubled.
        ("vx disk list --tag x", "'x*'{x*}"),
        ("vx disk list --tag j", "'j b'{j b}"),
        ("vx disk list --tag ~n", "'~nobody'{~nobody}"),
        (
            "vx disk list --tag w",
            "'w\\u2019\\u2019;New-Item made-by-a-quote;\\u2019\\u2019'{w\\u2019;New-Item made-by-a-quote;\\u2019}",
        ),
    ];
    // Each completed line is run too, here among files a bare * would match: the value reaches vx whole, and nothing
    // in it runs.
    let runs = [
        ("vx disk list --tag x", "x*"),
        ("vx disk list --tag j", "j b"),
        ("vx disk list --tag ~n", "~nobody"),
        (
            "vx disk list --tag w",
            "w\u{2019};New-Item made-by-a-quote;\u{2019}",
        ),
        ("vx disk list --tag q", "q;touch made-by-semicolon"),
        ("vx disk list --tag k", "k$(touch made-by-substitution)"),
    ];
    let here = std::env::temp_dir().join("vx-completion-powershell-here");
    std::fs::create_dir_all(&here).expect("a directory");
    for file in ["xa", "xb"] {
        std::fs::write(here.join(file), b"").expect("a file");
    }
    let made = [
        "made-by-a-quote",
        "made-by-semicolon",
        "made-by-substitution",
    ]
    .map(|file| here.join(file));
    // What is shown is plain ASCII, whatever the console's encoding: any other character as \uXXXX.
    let mut script = String::from(
        "$ErrorActionPreference = 'Stop'\n& $env:VX_UNDER_TEST completion powershell | Out-String | Invoke-Expression\n\
         function shown($text) { -join ($text.ToCharArray() | ForEach-Object { if ([int]$_ -ge 32 -and [int]$_ -lt 127) { $_ } else { '\\u{0:X4}' -f [int]$_ } }) }\n",
    );
    for (line, _) in lines {
        script.push_str(&format!(
            "$found = TabExpansion2 -inputScript '{quoted}' -cursorColumn {}\n\
             ($found.CompletionMatches | ForEach-Object {{ (shown $_.CompletionText) + '{{' + (shown $_.ToolTip) + '}}' }}) -join ' '\n",
            line.len(),
            quoted = line.replace('\'', "''"),
        ));
    }
    // A value that is PowerShell's stop-parsing token could never reach vx: it is not offered.
    script.push_str(
        "$found = TabExpansion2 -inputScript 'vx disk list --tag -' -cursorColumn 20\n\
         'offered for -: ' + (($found.CompletionMatches | ForEach-Object { shown $_.CompletionText }) -join ' ')\n",
    );
    for (line, _) in runs {
        script.push_str(&format!(
            "$typed = '{quoted}'\n\
             $found = TabExpansion2 -inputScript $typed -cursorColumn $typed.Length\n\
             $completed = $typed.Substring(0, $found.ReplacementIndex) + $found.CompletionMatches[0].CompletionText + $typed.Substring($found.ReplacementIndex + $found.ReplacementLength)\n\
             try {{ $null = Invoke-Expression $completed 2>$null }} catch {{}}\n",
            quoted = line.replace('\'', "''"),
        ));
    }
    let home = std::env::temp_dir().join("vx-completion-tests");
    std::fs::create_dir_all(&home).expect("a home");
    let file = home.join("completes.ps1");
    std::fs::write(&file, &script).expect("the script is written");
    for shell in shells {
        for file in &made {
            let _ = std::fs::remove_file(file);
        }
        MATCHED_TAGS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        let run = Command::new(shell)
            .current_dir(&here)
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
        let mut wanted: Vec<&str> = lines.iter().map(|(_, wanted)| *wanted).collect();
        wanted.push("offered for -: ");
        assert_eq!(got, wanted, "{shell}");
        let matched = MATCHED_TAGS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        for (line, value) in runs {
            assert!(
                matched.iter().any(|tag| tag == value),
                "{shell}: {line:?} completed and run did not reach vx as {value:?}: {matched:?}"
            );
        }
        for file in &made {
            assert!(
                !file.exists(),
                "{shell}: a completed value ran a command: {} was made",
                file.display()
            );
        }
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

/// What a real bash at a terminal of its own puts on the line when each line is typed and then a Tab: the script `vx
/// completion bash` prints, read as a person's shell reads it. bash breaks a word at `=` and `:`; what it puts in is
/// the whole value all the same. `VX_TEST_BASH` names another bash to run (an old one, as macOS's 3.2).
#[cfg(unix)]
#[test]
fn bash_at_a_terminal_completes_the_parts_of_a_word_whole() {
    let api = fake(10);
    let Some(at) = api.at else { unreachable!() };
    let lines = [
        ("vx mach", "vx machine"),
        ("vx completion f", "vx completion fish"),
        ("vx disk get d-9", "vx disk get d-91bc"),
        (
            "vx disk list --label env=p",
            "vx disk list --label env=prod",
        ),
        (
            "vx disk list --label env=p --json\x02\x02\x02\x02\x02\x02\x02",
            "vx disk list --label env=prod --json",
        ),
        (
            "vx disk list --label=env=p",
            "vx disk list --label=env=prod",
        ),
        (
            "vx machine create --block data=d-7",
            "vx machine create --block data=d-7f3a",
        ),
        (
            "vx port route p-1 --to m-5e21:eth1",
            "vx port route p-1 --to m-5e21:eth1:",
        ),
        (
            "vx port route p-1 --to m-5e21:",
            "vx port route p-1 --to m-5e21:eth",
        ),
        // An answer is put in as vx gives it, never taken for a path.
        ("vx disk list --tag x", "vx disk list --tag x\\*"),
        // Nothing to offer: nothing put in, and nothing said.
        ("vx completion zz", "vx completion zz"),
    ];
    let shell = std::env::var_os("VX_TEST_BASH").unwrap_or_else(|| "bash".into());
    // Files an answer with `*` in it would match, were it expanded as a path; a shell that stops at a variable that
    // was never set.
    let here = std::env::temp_dir().join("vx-completion-typed-here");
    std::fs::create_dir_all(&here).expect("a directory");
    for file in ["xa", "xb"] {
        std::fs::write(here.join(file), b"").expect("a file");
    }
    let teach = format!(
        // `source <(…)` reads nothing in bash 3.2; `eval` reads the script in every bash.
        "bind 'set bell-style none' 2>/dev/null; cd {}; set -u; eval \"$(vx completion bash)\"",
        here.display()
    );
    let typed = typed::Typing::start(
        &shell,
        &["--norc", "--noprofile", "-i"],
        &[],
        &teach,
        "\"$(fc -ln -1)\"",
        at,
    );
    let mut wrong = Vec::new();
    for (line, wanted) in lines {
        let got = typed.tab(line);
        if got.trim_end() != wanted {
            wrong.push(format!("{line:?} + Tab gave {got:?}, not {wanted:?}"));
        }
        // An answer that ends in `=` or `:` goes on, so no space after it.
        if wanted.ends_with([':', '=']) && got.ends_with(' ') {
            wrong.push(format!("{line:?} + Tab put a space after {wanted:?}"));
        }
    }
    let shown = typed.shown();
    if shown.contains("unbound variable") {
        wrong.push(format!("the script said what it had not set: {shown:?}"));
    }
    // What is completed is one word, whatever it holds, and reaches the command as the value itself: the line is run.
    let made = ["made-by-semicolon", "made-by-substitution"].map(|file| here.join(file));
    for file in &made {
        let _ = std::fs::remove_file(file);
    }
    for (line, value) in [
        ("vx disk list --tag q", "q;touch made-by-semicolon"),
        ("vx disk list --tag k", "k$(touch made-by-substitution)"),
        ("vx disk list --tag j", "j b"),
        // Never a home directory in its place, as bash would read a ~ at the start of a word.
        ("vx disk list --tag ~n", "~nobody"),
        // Nor after a = or a :, as bash reads a word shaped like an assignment.
        ("vx disk list --tag r", "r=~root"),
        ("vx disk list --label team=h", "team=h:~root"),
        ("vx disk list --label team=a", "team=a b;c"),
    ] {
        let mut wanted: Vec<String> = line.split(' ').map(str::to_owned).collect();
        wanted.pop();
        wanted.push(value.to_owned());
        let got = typed.tab_and_run(line);
        if got != wanted {
            wrong.push(format!(
                "{line:?} + Tab, run, gave the words {got:?}, not {wanted:?}"
            ));
        }
    }
    for file in &made {
        if file.exists() {
            wrong.push(format!(
                "a completed word ran a command: {} was made",
                file.display()
            ));
        }
    }
    // vx failing, in a shell that ends at a command that fails: the shell is still there after the Tab.
    let stub = std::env::temp_dir().join("vx-completion-typed-failing");
    std::fs::create_dir_all(&stub).expect("a directory");
    let failing = stub.join("vx");
    std::fs::write(&failing, b"#!/bin/sh\nexit 1\n").expect("the stub");
    std::fs::set_permissions(
        &failing,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .expect("the stub runs");
    let teach = format!(
        "bind 'set bell-style none' 2>/dev/null; eval \"$(vx completion bash)\"; PATH={}:$PATH; set -e",
        stub.display()
    );
    let ending = typed::Typing::start(
        &shell,
        &["--norc", "--noprofile", "-i"],
        &[],
        &teach,
        "\"$(fc -ln -1)\"",
        at,
    );
    match ending.tab_or_gone("vx disk get d-9") {
        Some(got) if got.trim_end() == "vx disk get d-9" => {}
        Some(got) => wrong.push(format!("with vx failing, the Tab gave {got:?}")),
        None => wrong.push("with vx failing, the Tab ended the shell".to_owned()),
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[cfg(unix)]
mod typed {
    use std::ffi::OsStr;
    use std::io::{Read, Write};
    use std::net::Ipv4Addr;
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use nix::libc;
    use nix::pty::{Winsize, openpty};

    const WITHIN: Duration = Duration::from_secs(20);

    /// A shell at a terminal of its own, started with ARGUMENTS so that no file of the person's own is read, and taught
    /// by TEACH, the line that reads the script vx prints; LAST is what gives the line entered last.
    pub struct Typing {
        master: Mutex<std::fs::File>,
        shown: Arc<Mutex<Vec<u8>>>,
        child: Mutex<Child>,
        asked: Mutex<usize>,
        /// The words that give the line entered last, as the shell reads them.
        last: &'static str,
    }

    impl Typing {
        pub fn start(
            shell: &OsStr,
            arguments: &[&str],
            environment: &[(&str, &str)],
            teach: &str,
            last: &'static str,
            api: Ipv4Addr,
        ) -> Self {
            let size = Winsize {
                ws_row: 40,
                ws_col: 400,
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            let pty = openpty(Some(&size), None).expect("a pseudo-terminal");
            let home = std::env::temp_dir().join("vx-completion-typed");
            std::fs::create_dir_all(&home).expect("a home");
            let slave = pty.slave;
            let (stdin, stdout, stderr) = (
                slave.try_clone().expect("the terminal"),
                slave.try_clone().expect("the terminal"),
                slave.try_clone().expect("the terminal"),
            );
            let mut command = Command::new(shell);
            command
                .args(arguments)
                .env_clear()
                .env("PATH", super::path_with_vx())
                .env("HOME", &home)
                .env("LOCALAPPDATA", &home)
                .env("TERM", "dumb")
                .env("PS1", "")
                .env("INPUTRC", "/dev/null")
                .env("VIRTAX_API", api.to_string())
                .env("VIRTAX_API_KEY", "key")
                .envs(environment.iter().copied())
                .stdin(Stdio::from(stdin))
                .stdout(Stdio::from(stdout))
                .stderr(Stdio::from(stderr));
            let raw = slave.as_raw_fd();
            // SAFETY: setsid and TIOCSCTTY are async-signal-safe; the terminal is the shell's own.
            unsafe {
                command.pre_exec(move || {
                    if libc::setsid() < 0 || libc::ioctl(raw, libc::TIOCSCTTY, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            let child = command.spawn().expect("bash runs");
            drop(slave);
            let master = std::fs::File::from(pty.master);
            let shown = Arc::new(Mutex::new(Vec::new()));
            let mut reading = master.try_clone().expect("the terminal");
            let filling = Arc::clone(&shown);
            std::thread::spawn(move || {
                let mut buffer = [0; 4096];
                while let Ok(read) = reading.read(&mut buffer) {
                    if read == 0 {
                        break;
                    }
                    filling
                        .lock()
                        .expect("what is shown")
                        .extend_from_slice(&buffer[..read]);
                }
            });
            let typing = Self {
                master: Mutex::new(master),
                shown,
                child: Mutex::new(child),
                asked: Mutex::new(0),
                last,
            };
            typing.run(teach);
            typing
        }

        fn send(&self, bytes: &[u8]) {
            let mut master = self.master.lock().expect("the terminal");
            master.write_all(bytes).expect("the terminal takes it");
            master.flush().expect("the terminal takes it");
        }

        /// Runs `line` and waits until it is done.
        fn run(&self, line: &str) {
            let marker = self.next_marker();
            self.send(format!("{line}\r").as_bytes());
            self.send(format!("printf '%s\\n' '{marker}'\r").as_bytes());
            self.wait_for(&format!("\n{marker}"));
        }

        fn next_marker(&self) -> String {
            let mut asked = self.asked.lock().expect("a count");
            *asked += 1;
            format!("MARK{}", *asked)
        }

        fn wait_for(&self, wanted: &str) -> String {
            let started = Instant::now();
            loop {
                let shown = String::from_utf8_lossy(&self.shown.lock().expect("what is shown"))
                    .into_owned();
                if shown.contains(wanted) {
                    return shown;
                }
                assert!(
                    started.elapsed() < WITHIN,
                    "{wanted:?} never shown: {shown:?}"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        /// Types `line` and a Tab, and gives the line as it then stands: it is made a comment (Ctrl-A, `#`), entered,
        /// and read back from the history.
        /// All the terminal has shown.
        pub fn shown(&self) -> String {
            String::from_utf8_lossy(&self.shown.lock().expect("what is shown")).into_owned()
        }

        /// As [`Self::tab`], or None when the shell is gone after the Tab.
        pub fn tab_or_gone(&self, line: &str) -> Option<String> {
            self.send(line.as_bytes());
            self.send(b"\t");
            let started = Instant::now();
            while started.elapsed() < Duration::from_secs(2) {
                if self
                    .child
                    .lock()
                    .expect("the shell")
                    .try_wait()
                    .ok()
                    .flatten()
                    .is_some()
                {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Some(self.read_back())
        }

        /// Types `line` and a Tab, puts a printf of each word before it (Ctrl-A), runs it, and gives the words as the
        /// command received them.
        pub fn tab_and_run(&self, line: &str) -> Vec<String> {
            let from = self.shown().len();
            self.send(line.as_bytes());
            self.send(b"\t\x01printf 'ARG<%s>\\n' \r");
            let marker = self.next_marker();
            self.send(format!("printf '%s\\n' '{marker}'\r").as_bytes());
            let shown = self.wait_for(&format!("\n{marker}"));
            shown
                .get(from..)
                .unwrap_or_default()
                .split('\n')
                .map(|line| line.trim_end_matches('\r'))
                .filter_map(|line| line.strip_prefix("ARG<")?.strip_suffix('>'))
                .map(str::to_owned)
                .collect()
        }

        pub fn tab(&self, line: &str) -> String {
            self.send(line.as_bytes());
            // The shell asks vx and puts the answer in before it reads the next key: what follows the Tab waits for it.
            self.send(b"\t");
            self.read_back()
        }

        /// The line as it stands: made a comment (Ctrl-A, `#`), entered, and read back from the history.
        fn read_back(&self) -> String {
            self.send(b"\x01#\r");
            let marker = self.next_marker();
            self.send(format!("printf '%s<%s>\\n' '{marker}' {}\r", self.last).as_bytes());
            let shown = self.wait_for(&format!("\n{marker}<"));
            let from = shown.rfind(&format!("\n{marker}<")).expect("the marker") + marker.len() + 2;
            let rest = &shown[from..];
            let to = rest
                .find(">\r\n")
                .or_else(|| rest.find(">\n"))
                .expect("the end");
            let got = rest[..to].trim_start();
            got.strip_prefix('#').unwrap_or(got).to_owned()
        }
    }

    impl Drop for Typing {
        fn drop(&mut self) {
            let mut child = self.child.lock().expect("bash");
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

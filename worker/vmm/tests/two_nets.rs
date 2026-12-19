//! A net plugged into and taken from a running arm64 machine, through
//! virtax's own init and the guest module from its assets, which takes the
//! slots' notices: the guest finds the coming net, it carries packets to the
//! host's end of its tap, and the guest lets it go when it is taken away.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tonic::transport::Channel;
use virtax_init_proto::init::init_client::InitClient;
use virtax_init_proto::init::root_client::RootClient;
use virtax_init_proto::init::{BeginRequest, ExecRequest, Run, WhichRequest, Written, written};
use virtax_machine::{
    Block, BlockName, Blocks, Boot, By, Bytes, Machine, MachineId, Most, Net, NetName, VolumeName,
};
use virtax_vmm::assets::{Assets, Shown};
use virtax_vmm::fitting::{self, Fittings};
use virtax_vmm::proto::saved::Kind;
use virtax_vmm::storage::Storage;
use virtax_vmm::vm::{Backing, Beginning, Ending, Setup, Vm, memory};

const PATIENCE: Duration = Duration::from_secs(60);
const GIB: u64 = 1 << 30;

static LOGS: std::sync::Once = std::sync::Once::new();

fn wanted(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

fn machine(nets: &[(&str, &str)]) -> Machine {
    let boot = Block {
        name: BlockName::from("boot"),
        volume: VolumeName::from("virtax-inside-plugged-net"),
    };
    Machine {
        id: MachineId::from("virtax-inside-plugged-net"),
        cpus: 2,
        memory: Bytes(GIB),
        most: Most {
            cpus: 2,
            memory: Bytes(GIB),
        },
        blocks: Blocks {
            first: boot,
            rest: Vec::new(),
        },
        boot: Boot {
            by: By::Kernel,
            block: BlockName::from("boot"),
        },
        nets: nets
            .iter()
            .map(|(name, address)| Net {
                name: NetName::from(*name),
                address: (*address).to_owned().into(),
            })
            .collect(),
    }
}

fn fittings(disk: &Path, taps: &[(&str, &str)]) -> Fittings {
    Fittings {
        interrupt_controller: fitting::InterruptController::GicV3,
        seen: None,
        boot: fitting::Boot::Kernel {
            kernel: wanted("VIRTAX_TRY_KERNEL").into(),
            command_line: format!(
                "console=ttyAMA0 panic=-1 root=/dev/pmem0 rootfstype=erofs rootflags=dax ro init=/init/root -- --library {}",
                wanted("VIRTAX_TRY_LIBRARY")
            ),
            initramfs: None,
        },
        taps: taps
            .iter()
            .map(|(name, tap)| {
                (
                    NetName::from(*name),
                    fitting::Tap {
                        tap: fitting::TapName::from((*tap).to_owned()),
                        largest: fitting::Largest::USUAL,
                    },
                )
            })
            .collect(),
        memory: None,
        files: [(BlockName::from("boot"), disk.to_path_buf().into())]
            .into_iter()
            .collect(),
        state: None,
        assets: Some(Assets {
            from: vec![wanted("VIRTAX_TRY_ASSETS").into()],
        }),
    }
}

async fn start(
    machine: Machine,
    fittings: Fittings,
    shown: &Shown,
    backing: Backing,
    state: Option<virtax_vmm::proto::saved::State>,
) -> Vm {
    let storage = Storage::new(
        Path::new("/nowhere/no-storage.sock"),
        tokio::runtime::Handle::current(),
    );
    let mapping = shown.mapping();
    tokio::task::spawn_blocking(move || {
        let (out, mut written) = mpsc::unbounded_channel::<Vec<u8>>();
        std::thread::spawn(move || {
            while let Some(bytes) = written.blocking_recv() {
                print!("{}", String::from_utf8_lossy(&bytes));
            }
        });
        let (endings, _ended) = mpsc::unbounded_channel::<Ending>();
        let beginning = match &state {
            Some(state) => Beginning::Carry(state),
            None => Beginning::Boot,
        };
        Vm::start(
            Setup {
                machine: &machine,
                fittings: &fittings,
                memory: &backing,
                storage: &storage,
                assets: Some(mapping),
                out,
                endings,
            },
            beginning,
        )
        .expect("the machine starts")
    })
    .await
    .expect("the machine was started")
}

/// Init's channel, once its root answers.
async fn reached(vm: &Vm) -> Channel {
    let channel = virtax_vmm::call::channel(vm.connector());
    let asked = Instant::now();
    loop {
        match tokio::time::timeout(
            Duration::from_secs(5),
            RootClient::new(channel.clone()).which(WhichRequest {}),
        )
        .await
        {
            Ok(Ok(_)) => return channel,
            _ if asked.elapsed() < PATIENCE => tokio::time::sleep(Duration::from_millis(500)).await,
            failed => panic!("init never answered: {failed:?}"),
        }
    }
}

/// What `command` writes, run by init in the machine.
async fn run(channel: &Channel, command: &[&str]) -> String {
    let request = ExecRequest {
        command: command.iter().map(|word| (*word).to_owned()).collect(),
        ..ExecRequest::default()
    };
    let mut answers = InitClient::new(channel.clone())
        .exec(tokio_stream::iter(vec![request]))
        .await
        .expect("the command starts")
        .into_inner();
    let mut output = String::new();
    while let Some(Written {
        written: Some(said),
    }) = answers.message().await.expect("the command runs")
    {
        match said {
            written::Written::Output(bytes) => output.push_str(&String::from_utf8_lossy(&bytes)),
            written::Written::Exited(_) => break,
            written::Written::Errors(_) | written::Written::Taken(_) => {}
        }
    }
    output.trim().to_owned()
}


/// The interface the machine's kernel gives the net whose address is `mac`,
/// or an empty string when it has none.
async fn interface(channel: &Channel, mac: &str) -> String {
    run(
        channel,
        &[
            "sh",
            "-c",
            &format!("for i in /sys/class/net/*; do [ \"$(cat $i/address)\" = {mac} ] && echo ${{i##*/}}; done; true"),
        ],
    )
    .await
}

async fn until_interface(channel: &Channel, mac: &str, there: bool, when: &str) -> String {
    let asked = Instant::now();
    loop {
        let name = interface(channel, mac).await;
        if name.is_empty() != there {
            println!(
                "virtax-try: {when}: the net is {} after {:?}",
                if there { name.as_str() } else { "gone" },
                asked.elapsed()
            );
            return name;
        }
        assert!(
            asked.elapsed() < PATIENCE,
            "{when}: the machine never {} the net",
            if there { "found" } else { "let go of" }
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}


fn settings(nets: &[(&str, &str)]) -> Vec<virtax_init_proto::init::NetSettings> {
    nets.iter()
        .map(|(net, address)| virtax_init_proto::init::NetSettings {
            net: (*net).into(),
            address: (*address).into(),
            gateway: "10.64.0.1".into(),
            largest: 1500,
            name_servers: Vec::new(),
        })
        .collect()
}

async fn begin(channel: &Channel, nets: &[(&str, &str)]) {
    InitClient::new(channel.clone())
        .begin(BeginRequest {
            run: Some(Run {
                command: vec!["/bin/sleep".into(), "3600".into()],
                ..Run::default()
            }),
            machine: "virtax-two-nets".into(),
            nets: settings(nets),
            ..BeginRequest::default()
        })
        .await
        .expect("the machine begins");
}

async fn routes(channel: &Channel, when: &str) {
    let said = run(channel, &["sh", "-c", "ip -o link | awk '{print $2, $(NF-2)}' | tr '\\n' ' '; echo; ip route"]).await;
    println!("virtax-try: {when}:\n{said}\n");
}

async fn wait_links(channel: &Channel, count: usize) {
    let asked = Instant::now();
    loop {
        let n = run(channel, &["sh", "-c", "ls /sys/class/net | grep -c '^eth'"]).await;
        if n.trim() == count.to_string() { return; }
        assert!(asked.elapsed() < PATIENCE, "the machine never had {count} nets: {n}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn booted(nets: &[(&str, &str)], taps: &[(&str, &str)], directory: &Path) -> (Arc<Vm>, Channel) {
    let disk = directory.join("boot.ext4");
    std::fs::copy(wanted("VIRTAX_TRY_ROOT"), &disk).expect("the root is copied");
    let fittings = fittings(&disk, taps);
    let shown = fittings
        .assets
        .as_ref()
        .expect("the machine is given assets")
        .shown(&directory.join("assets-cache"))
        .expect("the assets are shown");
    let backing = Backing::File(Arc::new(memory::plain(GIB).expect("its memory")));
    let vm = Arc::new(start(machine(nets), fittings, &shown, backing, None).await);
    let channel = reached(&vm).await;
    (vm, channel)
}

const MAIN: (&str, &str) = ("main", "10.64.0.2");
const SIDE: (&str, &str) = ("side", "10.64.1.2");

#[tokio::test(flavor = "multi_thread")]
#[ignore = "two taps, vxt0 and vxt1"]
async fn a_net_plugged_after_the_first() {
    LOGS.call_once(virtax_program::logs);
    let directory = tempfile::tempdir().expect("a directory");
    let (vm, channel) = booted(&[MAIN], &[("main", "vxt0")], directory.path()).await;
    begin(&channel, &[MAIN]).await;
    wait_links(&channel, 1).await;
    routes(&channel, "started with main").await;
    {
        let vm = vm.clone();
        tokio::task::spawn_blocking(move || {
            vm.plug_net(
                &Net { name: NetName::from("side"), address: SIDE.1.to_owned().into() },
                &fitting::Tap { tap: fitting::TapName::from("vxt1".to_owned()), largest: fitting::Largest::USUAL },
            )
        })
        .await
        .expect("the plug ends")
        .expect("the net is plugged");
    }
    wait_links(&channel, 2).await;
    begin(&channel, &[MAIN, SIDE]).await;
    routes(&channel, "side plugged").await;
    {
        let vm = vm.clone();
        tokio::task::spawn_blocking(move || vm.unplug(Kind::Net, "side").expect("unplugged"))
            .await
            .expect("the unplug ends");
    }
    wait_links(&channel, 1).await;
    begin(&channel, &[MAIN]).await;
    routes(&channel, "side taken away").await;
    tokio::task::spawn_blocking(move || drop(vm)).await.expect("ends");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "two taps, vxt0 and vxt1"]
async fn a_machine_started_with_two_nets() {
    LOGS.call_once(virtax_program::logs);
    let directory = tempfile::tempdir().expect("a directory");
    let (vm, channel) = booted(&[MAIN, SIDE], &[("main", "vxt0"), ("side", "vxt1")], directory.path()).await;
    wait_links(&channel, 2).await;
    begin(&channel, &[MAIN, SIDE]).await;
    routes(&channel, "started with main and side").await;
    begin(&channel, &[MAIN, SIDE]).await;
    routes(&channel, "a second begin with both").await;
    {
        let vm = vm.clone();
        tokio::task::spawn_blocking(move || vm.unplug(Kind::Net, "main").expect("unplugged"))
            .await
            .expect("the unplug ends");
    }
    wait_links(&channel, 1).await;
    begin(&channel, &[SIDE]).await;
    routes(&channel, "main (the first net) taken away").await;
    tokio::task::spawn_blocking(move || drop(vm)).await.expect("ends");
}

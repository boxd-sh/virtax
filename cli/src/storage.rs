#![expect(dead_code, reason = "the views wait for the control API's answers")]

use std::collections::BTreeMap;
use std::io::Read;

use clap::{Args, Subcommand};

use crate::Ran;
use crate::cluster::{INTERRUPTED, interruptible};
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::failure::{Class, Failure};
use crate::out::{Item, Shown, Status, Table, View};
use crate::shown;
use crate::words::{self, Describe, Filter, Redescribe, SecretRef};

fn unwired() -> Failure {
    Failure::unavailable("not wired to the API yet")
}

pub struct About {
    pub labels: BTreeMap<String, String>,
    pub tags: Vec<String>,
}

impl About {
    pub fn fields(&self) -> [(&'static str, Shown); 2] {
        [
            ("Labels", shown::labelled(&self.labels).into()),
            ("Tags", self.tags.clone().into()),
        ]
    }
}

pub struct NetworkShown {
    pub id: String,
    pub name: Option<String>,
    pub about: About,
}

fn network_item(network: &NetworkShown) -> View {
    let mut fields = vec![
        ("ID", network.id.as_str().into()),
        ("Name", network.name.clone().into()),
    ];
    fields.extend(network.about.fields());
    View::Item(Item { fields })
}

fn network_table(networks: &[NetworkShown]) -> View {
    View::Table(Table {
        headings: vec!["ID", "NAME"],
        rows: networks
            .iter()
            .map(|network| vec![network.id.as_str().into(), network.name.clone().into()])
            .collect(),
        empty: "No networks.",
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskState {
    Failed,
    Making,
    Frozen,
    Ready,
}

impl DiskState {
    pub fn of(failed: bool, ready: bool, frozen: bool) -> Self {
        match (failed, ready, frozen) {
            (true, _, _) => Self::Failed,
            (false, false, _) => Self::Making,
            (false, true, true) => Self::Frozen,
            (false, true, false) => Self::Ready,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::Failed => "failed",
            Self::Making => "making",
            Self::Frozen => "frozen",
            Self::Ready => "ready",
        }
    }
}

pub struct Says {
    pub image: String,
    pub command: Vec<String>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub workdir: Option<String>,
    pub user: Option<String>,
}

pub struct DiskShown {
    pub id: String,
    pub name: Option<String>,
    pub size: u64,
    pub state: DiskState,
    pub failed: Option<String>,
    pub says: Option<Says>,
    pub about: About,
}

fn disk_item(disk: &DiskShown) -> View {
    let says = disk.says.as_ref();
    let command = says
        .map(|says| {
            says.command
                .iter()
                .chain(&says.args)
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|command| !command.is_empty());
    let mut fields = vec![
        ("ID", disk.id.as_str().into()),
        ("Name", disk.name.clone().into()),
        ("Size", shown::bytes(disk.size).into()),
        ("State", disk.state.word().into()),
        ("Failed", disk.failed.clone().into()),
        ("Image", says.map(|says| says.image.clone()).into()),
        ("Command", command.into()),
        ("Workdir", says.and_then(|says| says.workdir.clone()).into()),
        ("User", says.and_then(|says| says.user.clone()).into()),
        (
            "Variables",
            says.map(|says| says.env.keys().cloned().collect::<Vec<_>>())
                .unwrap_or_default()
                .into(),
        ),
    ];
    fields.extend(disk.about.fields());
    View::Item(Item { fields })
}

fn disk_table(disks: &[DiskShown]) -> View {
    View::Table(Table {
        headings: vec!["ID", "NAME", "SIZE", "STATE", "IMAGE"],
        rows: disks
            .iter()
            .map(|disk| {
                vec![
                    disk.id.as_str().into(),
                    disk.name.clone().into(),
                    shown::bytes(disk.size).into(),
                    disk.state.word().into(),
                    disk.says.as_ref().map(|says| says.image.clone()).into(),
                ]
            })
            .collect(),
        empty: "No disks.",
    })
}

fn grown(disk: &DiskShown) -> View {
    View::Text(format!(
        "The disk {} is {}.",
        disk.id,
        shown::bytes(disk.size)
    ))
}

pub struct PointShown {
    pub id: String,
    pub name: Option<String>,
    pub of: String,
    pub ready: bool,
    pub kind: String,
    pub cpus: u32,
    pub memory: u64,
    pub disks: Vec<(String, String)>,
    pub about: About,
}

pub fn point_item(point: &PointShown) -> View {
    let mut fields = vec![
        ("ID", point.id.as_str().into()),
        ("Name", point.name.clone().into()),
        ("Machine", point.of.as_str().into()),
        ("Ready", shown::yes(point.ready).into()),
        ("Kind", point.kind.as_str().into()),
        ("Processors", point.cpus.to_string().into()),
        ("Memory", shown::bytes(point.memory).into()),
        (
            "Disks",
            point
                .disks
                .iter()
                .map(|(name, disk)| format!("{name}  {disk}"))
                .collect::<Vec<_>>()
                .into(),
        ),
    ];
    fields.extend(point.about.fields());
    View::Item(Item { fields })
}

fn point_table(points: &[PointShown]) -> View {
    View::Table(Table {
        headings: vec!["ID", "NAME", "MACHINE", "KIND", "READY"],
        rows: points
            .iter()
            .map(|point| {
                vec![
                    point.id.as_str().into(),
                    point.name.clone().into(),
                    point.of.as_str().into(),
                    point.kind.as_str().into(),
                    shown::yes(point.ready).into(),
                ]
            })
            .collect(),
        empty: "No points.",
    })
}

fn removed(what: &str, id: &str) -> View {
    View::Text(format!("Removed the {what} {id}."))
}

#[derive(Args)]
pub struct NetworkId {
    #[arg(help = "the network", add = completion::thing(Thing::Network))]
    id: String,
}

#[derive(Args)]
pub struct NetworkCreate {
    #[command(flatten)]
    describe: Describe,
}

#[derive(Args)]
pub struct NetworkList {
    #[command(flatten)]
    filter: Filter,
}

#[derive(Args)]
pub struct NetworkUpdate {
    #[arg(help = "the network", add = completion::thing(Thing::Network))]
    id: String,
    #[command(flatten)]
    redescribe: Redescribe,
}

#[derive(Subcommand)]
pub enum Network {
    #[command(about = "Create a network")]
    Create(NetworkCreate),
    #[command(about = "Show a network")]
    Get(NetworkId),
    #[command(about = "List networks")]
    List(NetworkList),
    #[command(about = "Change a network's name, labels or tags")]
    Update(NetworkUpdate),
    #[command(about = "Remove a network that no machine has a net on")]
    Remove(NetworkId),
}

impl Network {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx.control()?;
        match self {
            Self::Create(_) | Self::Get(_) | Self::List(_) | Self::Update(_) | Self::Remove(_) => {
                Err(unwired())
            }
        }
    }
}

#[derive(Args)]
pub struct DiskId {
    #[arg(help = "the disk", add = completion::thing(Thing::Disk))]
    id: String,
}

#[derive(Args)]
pub struct DiskCreate {
    #[arg(value_parser = words::size, help = "how large, such as 20G")]
    amount: u64,
    #[command(flatten)]
    describe: Describe,
}

#[derive(Args)]
pub struct DiskFromImage {
    #[arg(help = "the image, as registries name it, such as docker.io/library/nginx:1.29")]
    image: String,
    #[command(flatten)]
    describe: Describe,
    #[arg(
        long,
        help = "the user to fetch the image as, for a registry that wants one"
    )]
    username: Option<String>,
    #[arg(
        long,
        value_parser = words::secret,
        add = completion::secret_word(),
        help = "the secret that holds that user's password, STORE/SECRET"
    )]
    password: Option<SecretRef>,
    #[arg(long, help = "read that user's password from standard input")]
    password_stdin: bool,
}

pub enum Password {
    Secret(SecretRef),
    Given(String),
}

pub struct Credentials {
    pub username: String,
    pub password: Option<Password>,
}

impl DiskFromImage {
    fn credentials(&self) -> Result<Option<Credentials>, Failure> {
        let password_given = self.password.is_some() || self.password_stdin;
        if self.username.is_none() && password_given {
            return Err(Failure::invalid("a password needs --username"));
        }
        if self.password.is_some() && self.password_stdin {
            return Err(Failure::invalid(
                "give --password or --password-stdin, not both",
            ));
        }
        let Some(username) = self.username.clone() else {
            return Ok(None);
        };
        let password = match (&self.password, self.password_stdin) {
            (Some(secret), _) => Some(Password::Secret(secret.clone())),
            (None, true) => Some(Password::Given(standard_input()?)),
            (None, false) => None,
        };
        Ok(Some(Credentials { username, password }))
    }
}

fn standard_input() -> Result<String, Failure> {
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .map_err(|_| Failure::invalid("standard input cannot be read as text"))?;
    if let Some(kept) = text.strip_suffix('\n') {
        text.truncate(kept.len());
    }
    Ok(text)
}

#[derive(Args)]
pub struct DiskFromUrl {
    #[arg(help = "the address of the raw disk image, such as https://example.com/debian.raw")]
    url: String,
    #[command(flatten)]
    describe: Describe,
}

#[derive(Args)]
pub struct DiskCopy {
    #[arg(help = "the disk to copy", add = completion::thing(Thing::Disk))]
    id: String,
    #[command(flatten)]
    describe: Describe,
}

#[derive(Args)]
pub struct DiskGrow {
    #[arg(help = "the disk", add = completion::thing(Thing::Disk))]
    id: String,
    #[arg(value_parser = words::size, help = "its new size, such as 40G")]
    to: u64,
}

#[derive(Args)]
pub struct DiskList {
    #[command(flatten)]
    filter: Filter,
    #[arg(long, help = "only frozen disks, the disks of points")]
    frozen: bool,
    #[arg(long, help = "only disks that no machine has as a block")]
    unused: bool,
}

#[derive(Args)]
pub struct DiskUpdate {
    #[arg(help = "the disk", add = completion::thing(Thing::Disk))]
    id: String,
    #[command(flatten)]
    redescribe: Redescribe,
}

#[derive(Subcommand)]
pub enum Disk {
    #[command(about = "Create a disk that holds an empty file system")]
    Create(DiskCreate),
    #[command(about = "Create a disk from an OCI image, for an oci machine to start from")]
    FromImage(DiskFromImage),
    #[command(about = "Create a disk that holds a raw disk image downloaded from an address")]
    FromUrl(DiskFromUrl),
    #[command(about = "Create a disk that holds what another one holds now")]
    Copy(DiskCopy),
    #[command(about = "Make a disk larger")]
    Grow(DiskGrow),
    #[command(about = "Show a disk")]
    Get(DiskId),
    #[command(about = "List disks")]
    List(DiskList),
    #[command(about = "Change a disk's name, labels or tags")]
    Update(DiskUpdate),
    #[command(about = "Wait until a disk is ready")]
    Wait(DiskId),
    #[command(about = "Remove a disk that no machine and no point has")]
    Remove(DiskId),
}

fn never_ready(disk: &str, why: &str) -> Failure {
    Failure::new(Class::Conflict, "the disk could not be made")
        .detail("disk", disk)
        .detail("why", why)
}

impl Disk {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        match self {
            Self::FromImage(command) => {
                let credentials = command.credentials()?;
                let _ = (credentials, cx.control()?);
                Err(unwired())
            }
            Self::Wait(command) => {
                let _ = cx.control()?;
                cx.out.status(
                    Status::Doing,
                    &format!("Waiting for the disk {}…", command.id),
                );
                match interruptible(async { Err::<(), Failure>(unwired()) }).await {
                    None => Ok(INTERRUPTED),
                    Some(waited) => waited.map(|()| 0),
                }
            }
            Self::Create(_)
            | Self::FromUrl(_)
            | Self::Copy(_)
            | Self::Grow(_)
            | Self::Get(_)
            | Self::List(_)
            | Self::Update(_)
            | Self::Remove(_) => {
                let _ = cx.control()?;
                Err(unwired())
            }
        }
    }
}

#[derive(Args)]
pub struct PointId {
    #[arg(help = "the point", add = completion::thing(Thing::Point))]
    id: String,
}

#[derive(Args)]
pub struct PointList {
    #[command(flatten)]
    filter: Filter,
    #[arg(
        long,
        help = "only the points of this machine",
        add = completion::thing(Thing::Machine)
    )]
    machine: Option<String>,
}

#[derive(Args)]
pub struct PointUpdate {
    #[arg(help = "the point", add = completion::thing(Thing::Point))]
    id: String,
    #[command(flatten)]
    redescribe: Redescribe,
}

#[derive(Subcommand)]
pub enum Point {
    #[command(about = "Show a point")]
    Get(PointId),
    #[command(about = "List points")]
    List(PointList),
    #[command(about = "Change a point's name, labels or tags")]
    Update(PointUpdate),
    #[command(
        about = "Wait until a point is ready, so that any worker can start a machine from it"
    )]
    Wait(PointId),
    #[command(about = "Remove a point and its frozen disks")]
    Remove(PointId),
}

impl Point {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx.control()?;
        match self {
            Self::Wait(command) => {
                cx.out.status(
                    Status::Doing,
                    &format!("Waiting for the point {}…", command.id),
                );
                match interruptible(async { Err::<(), Failure>(unwired()) }).await {
                    None => Ok(INTERRUPTED),
                    Some(waited) => waited.map(|()| 0),
                }
            }
            Self::Get(_) | Self::List(_) | Self::Update(_) | Self::Remove(_) => Err(unwired()),
        }
    }
}

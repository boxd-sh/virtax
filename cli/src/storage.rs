use std::collections::{BTreeMap, HashMap};
use std::io::Read;

use clap::{Args, Subcommand};
use virtax_control_api::{disk, network, point};
use virtax_machine::proto::{self as model, Described, Labels, Matching, Tags};

use crate::Ran;
use crate::again::asked_again;
use crate::cluster::{INTERRUPTED, interruptible};
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::failure::{Class, Failure};
use crate::json;
use crate::out::{Item, Shown, Status, Table, View};
use crate::shown;
use crate::words::{self, Describe, Filter, Redescribe, SecretRef};

pub fn described(flags: Describe) -> Described {
    Described {
        name: flags.name,
        labels: (!flags.label.is_empty()).then(|| Labels {
            labels: flags.label.into_iter().collect(),
        }),
        tags: (!flags.tag.is_empty()).then_some(Tags { tags: flags.tag }),
    }
}

pub fn redescribed(flags: Redescribe) -> Described {
    let mut described = described(flags.describe);
    if flags.no_labels {
        described.labels = Some(Labels::default());
    }
    if flags.no_tags {
        described.tags = Some(Tags::default());
    }
    described
}

pub fn matching(flags: Filter) -> Matching {
    Matching {
        name: flags.name,
        labels: flags.label.into_iter().collect(),
        tags: flags.tag,
    }
}

pub fn about(labels: &HashMap<String, String>, tags: &[String]) -> [(&'static str, Shown); 2] {
    let labels: BTreeMap<String, String> = labels
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    [
        ("Labels", shown::labelled(&labels).into()),
        ("Tags", tags.to_vec().into()),
    ]
}

pub fn named(name: &str) -> Shown {
    match name {
        "" => Shown::None,
        name => name.into(),
    }
}

fn network_item(network: &model::Network) -> View {
    let mut fields = vec![
        ("ID", network.id.as_str().into()),
        ("Name", named(&network.name)),
    ];
    fields.extend(about(&network.labels, &network.tags));
    View::Item(Item { fields })
}

fn network_table(networks: &[model::Network]) -> View {
    View::Table(Table {
        headings: vec!["ID", "NAME"],
        rows: networks
            .iter()
            .map(|network| vec![network.id.as_str().into(), named(&network.name)])
            .collect(),
        empty: "No networks.",
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiskState {
    Failed,
    Making,
    Frozen,
    Ready,
}

impl DiskState {
    fn of(disk: &model::Disk) -> Self {
        match (disk.failed.is_some(), disk.ready, disk.frozen) {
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

fn disk_item(disk: &model::Disk) -> View {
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
    let mut variables: Vec<String> = says
        .map(|says| says.env.keys().cloned().collect())
        .unwrap_or_default();
    variables.sort();
    let mut fields = vec![
        ("ID", disk.id.as_str().into()),
        ("Name", named(&disk.name)),
        ("Size", shown::bytes(disk.size).into()),
        ("State", DiskState::of(disk).word().into()),
        ("Failed", disk.failed.clone().into()),
        ("Waiting for", disk.waiting.clone().into()),
        ("Image", says.map(|says| says.image.clone()).into()),
        ("Command", command.into()),
        ("Workdir", says.and_then(|says| says.workdir.clone()).into()),
        ("User", says.and_then(|says| says.user.clone()).into()),
        ("Variables", variables.into()),
    ];
    fields.extend(about(&disk.labels, &disk.tags));
    View::Item(Item { fields })
}

fn disk_table(disks: &[model::Disk]) -> View {
    View::Table(Table {
        headings: vec!["ID", "NAME", "SIZE", "STATE", "IMAGE"],
        rows: disks
            .iter()
            .map(|disk| {
                vec![
                    disk.id.as_str().into(),
                    named(&disk.name),
                    shown::bytes(disk.size).into(),
                    DiskState::of(disk).word().into(),
                    disk.says.as_ref().map(|says| says.image.clone()).into(),
                ]
            })
            .collect(),
        empty: "No disks.",
    })
}

fn kind(point: &model::Point) -> Shown {
    let Some(shape) = point.shape.as_ref() else {
        return Shown::None;
    };
    match model::Kind::try_from(shape.kind) {
        Ok(model::Kind::Oci) => "oci".into(),
        Ok(model::Kind::Efi) => "efi".into(),
        Err(_) => Shown::None,
    }
}

pub fn point_item(point: &model::Point) -> View {
    let shape = point.shape.as_ref();
    let mut fields = vec![
        ("ID", point.id.as_str().into()),
        ("Name", named(&point.name)),
        ("Machine", point.of.as_str().into()),
        ("Ready", shown::yes(point.ready).into()),
        ("Failed", point.failed.clone().into()),
        ("Kind", kind(point)),
        (
            "Processors",
            shape.map(|shape| shape.cpus.to_string()).into(),
        ),
        (
            "Memory",
            shape.map(|shape| shown::bytes(shape.memory)).into(),
        ),
        (
            "Disks",
            point
                .disks
                .iter()
                .map(|one| format!("{}  {}", one.name, one.disk))
                .collect::<Vec<_>>()
                .into(),
        ),
    ];
    fields.extend(about(&point.labels, &point.tags));
    View::Item(Item { fields })
}

fn point_table(points: &[model::Point]) -> View {
    View::Table(Table {
        headings: vec!["ID", "NAME", "MACHINE", "KIND", "READY"],
        rows: points
            .iter()
            .map(|point| {
                vec![
                    point.id.as_str().into(),
                    named(&point.name),
                    point.of.as_str().into(),
                    kind(point),
                    shown::yes(point.ready).into(),
                ]
            })
            .collect(),
        empty: "No points.",
    })
}

const NETWORK: &str = "virtax.machine.Network";
const DISK: &str = "virtax.machine.Disk";
const POINT: &str = "virtax.machine.Point";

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
        let out = cx.out;
        let control = &mut cx.control().await?.network;
        match self {
            Self::Create(command) => {
                let made = control
                    .create(network::CreateRequest {
                        described: Some(described(command.describe)),
                    })
                    .await?
                    .into_inner();
                out.answer(json::of(&made, NETWORK), network_item(&made));
            }
            Self::Get(command) => {
                let network = control
                    .get(network::GetRequest {
                        network: command.id,
                    })
                    .await?
                    .into_inner();
                out.answer(json::of(&network, NETWORK), network_item(&network));
            }
            Self::List(command) => {
                let answer = control
                    .list(network::ListRequest {
                        matching: Some(matching(command.filter)),
                    })
                    .await?
                    .into_inner();
                out.answer(
                    json::of(&answer, "virtax.control.network.ListAnswer"),
                    network_table(&answer.networks),
                );
            }
            Self::Update(command) => {
                let network = control
                    .update(network::UpdateRequest {
                        network: command.id,
                        described: Some(redescribed(command.redescribe)),
                    })
                    .await?
                    .into_inner();
                out.answer(json::of(&network, NETWORK), network_item(&network));
            }
            Self::Remove(command) => {
                let answer = control
                    .remove(network::RemoveRequest {
                        network: command.id,
                    })
                    .await?
                    .into_inner();
                out.answer(
                    json::of(&answer, "virtax.control.network.RemoveAnswer"),
                    View::Text(format!("Removed the network {}.", answer.removed)),
                );
            }
        }
        Ok(0)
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
        help = "registry credentials saved earlier, to fetch the image signed in with",
        add = completion::thing(Thing::RegistryCredential)
    )]
    credentials: Option<String>,
    #[arg(
        long,
        help = "the user to fetch the image as, for a registry that wants one and with no saved credentials"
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

impl DiskFromImage {
    fn inline(&self) -> Result<Option<disk::Credentials>, Failure> {
        let password_given = self.password.is_some() || self.password_stdin;
        if self.username.is_none() && password_given {
            return Err(Failure::invalid("a password needs --username"));
        }
        if self.password.is_some() && self.password_stdin {
            return Err(Failure::invalid(
                "give --password or --password-stdin, not both",
            ));
        }
        if self.credentials.is_some() && (self.username.is_some() || password_given) {
            return Err(Failure::invalid(
                "give --credentials, or --username with a password, not both",
            ));
        }
        let Some(username) = self.username.clone() else {
            return Ok(None);
        };
        let password = match (&self.password, self.password_stdin) {
            (Some(secret), _) => disk::credentials::Password::Secret(model::SecretRef {
                store: secret.store.clone(),
                name: secret.name.clone(),
            }),
            (None, true) => disk::credentials::Password::Text(standard_input()?),
            (None, false) => disk::credentials::Password::Text(String::new()),
        };
        Ok(Some(disk::Credentials {
            username,
            password: Some(password),
        }))
    }
}

pub fn standard_input() -> Result<String, Failure> {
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
        let credentials = match &self {
            Self::FromImage(command) => command.inline()?,
            _ => None,
        };
        let out = cx.out;
        let control = &mut cx.control().await?.disk;
        let (disk, view): (model::Disk, fn(&model::Disk) -> View) = match self {
            Self::Create(command) => {
                let request = disk::CreateRequest {
                    size: command.amount,
                    described: Some(described(command.describe)),
                };
                (control.create(request).await?.into_inner(), disk_item)
            }
            Self::FromImage(command) => {
                let request = disk::FromImageRequest {
                    image: command.image,
                    credentials,
                    credential: command.credentials,
                    described: Some(described(command.describe)),
                };
                (control.from_image(request).await?.into_inner(), disk_item)
            }
            Self::FromUrl(command) => {
                let request = disk::FromUrlRequest {
                    url: command.url,
                    described: Some(described(command.describe)),
                };
                (control.from_url(request).await?.into_inner(), disk_item)
            }
            Self::Copy(command) => {
                let request = disk::CopyRequest {
                    disk: command.id,
                    described: Some(described(command.describe)),
                };
                (control.copy(request).await?.into_inner(), disk_item)
            }
            Self::Grow(command) => {
                let request = disk::GrowRequest {
                    disk: command.id,
                    size: command.to,
                };
                let grown = |disk: &model::Disk| {
                    View::Text(format!(
                        "The disk {} is {}.",
                        disk.id,
                        shown::bytes(disk.size)
                    ))
                };
                (control.grow(request).await?.into_inner(), grown)
            }
            Self::Get(command) => {
                let request = disk::GetRequest { disk: command.id };
                (control.get(request).await?.into_inner(), disk_item)
            }
            Self::Update(command) => {
                let request = disk::UpdateRequest {
                    disk: command.id,
                    described: Some(redescribed(command.redescribe)),
                };
                (control.update(request).await?.into_inner(), disk_item)
            }
            Self::Wait(command) => {
                out.status(
                    Status::Doing,
                    &format!("Waiting for the disk {}…", command.id),
                );
                let request = disk::ReadyRequest { disk: command.id };
                let disks = control.clone();
                let Some(waited) = interruptible(asked_again(|| {
                    let mut asked = disks.clone();
                    let request = request.clone();
                    async move { asked.ready(request).await }
                }))
                .await
                else {
                    return Ok(INTERRUPTED);
                };
                let disk = waited?;
                if let Some(why) = &disk.failed {
                    return Err(never_ready(&disk.id, why));
                }
                let ready =
                    |disk: &model::Disk| View::Text(format!("The disk {} is ready.", disk.id));
                (disk, ready)
            }
            Self::List(command) => {
                let request = disk::ListRequest {
                    frozen: command.frozen.then_some(true),
                    unused: command.unused.then_some(true),
                    matching: Some(matching(command.filter)),
                };
                let answer = control.list(request).await?.into_inner();
                out.answer(
                    json::of(&answer, "virtax.control.disk.ListAnswer"),
                    disk_table(&answer.disks),
                );
                return Ok(0);
            }
            Self::Remove(command) => {
                let request = disk::RemoveRequest { disk: command.id };
                let answer = control.remove(request).await?.into_inner();
                out.answer(
                    json::of(&answer, "virtax.control.disk.RemoveAnswer"),
                    View::Text(format!("Removed the disk {}.", answer.removed)),
                );
                return Ok(0);
            }
        };
        out.answer(json::of(&disk, DISK), view(&disk));
        Ok(0)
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
        let out = cx.out;
        let control = &mut cx.control().await?.point;
        match self {
            Self::Get(command) => {
                let request = point::GetRequest { point: command.id };
                let point = control.get(request).await?.into_inner();
                out.answer(json::of(&point, POINT), point_item(&point));
            }
            Self::List(command) => {
                let request = point::ListRequest {
                    of: command.machine,
                    matching: Some(matching(command.filter)),
                };
                let answer = control.list(request).await?.into_inner();
                out.answer(
                    json::of(&answer, "virtax.control.point.ListAnswer"),
                    point_table(&answer.points),
                );
            }
            Self::Update(command) => {
                let request = point::UpdateRequest {
                    point: command.id,
                    described: Some(redescribed(command.redescribe)),
                };
                let point = control.update(request).await?.into_inner();
                out.answer(json::of(&point, POINT), point_item(&point));
            }
            Self::Wait(command) => {
                out.status(
                    Status::Doing,
                    &format!("Waiting for the point {}…", command.id),
                );
                let request = point::ReadyRequest { point: command.id };
                let points = control.clone();
                let Some(waited) = interruptible(asked_again(|| {
                    let mut asked = points.clone();
                    let request = request.clone();
                    async move { asked.ready(request).await }
                }))
                .await
                else {
                    return Ok(INTERRUPTED);
                };
                let point = waited?;
                if let Some(why) = &point.failed {
                    return Err(Failure::new(
                        Class::Conflict,
                        "the point could not be kept, and never becomes ready",
                    )
                    .detail("point", point.id.as_str())
                    .detail("why", why.as_str()));
                }
                out.answer(
                    json::of(&point, POINT),
                    View::Text(format!("The point {} is ready.", point.id)),
                );
            }
            Self::Remove(command) => {
                let request = point::RemoveRequest { point: command.id };
                let answer = control.remove(request).await?.into_inner();
                out.answer(
                    json::of(&answer, "virtax.control.point.RemoveAnswer"),
                    View::Text(format!("Removed the point {}.", answer.removed)),
                );
            }
        }
        Ok(0)
    }
}

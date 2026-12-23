use std::io::{BufRead, IsTerminal, Read};
use std::path::Path;
use std::time::SystemTime;

use clap::{Args, Subcommand};
use virtax::{LicenseSeen, Licensed, NodeSize, ReportLicense, Reporting, UsageReport};

use crate::Ran;
use crate::cluster::INTERRUPTED;
use crate::cx::Cx;
use crate::failure::Failure;
use crate::machine::answer;
use crate::out::{Item, Status, View};
use crate::shown;

const DASH: &str = "-";

#[derive(Args)]
pub struct Install {
    #[arg(
        long,
        help = "the file that holds the license; standard input, unless given"
    )]
    file: Option<String>,
}

#[derive(Args)]
pub struct Nothing {}

#[derive(Subcommand)]
pub enum License {
    #[command(about = "Install a license, in place of the one the cluster has")]
    Install(Install),
    #[command(
        about = "Show the cluster's id and how it stands with its license; never the license's text"
    )]
    Get(Nothing),
    #[command(about = "Remove the cluster's license")]
    Remove(Nothing),
}

#[derive(Args)]
pub struct UsageReports {}

enum Text {
    Read(String),
    Interrupted,
}

fn when(at: Option<SystemTime>) -> Option<String> {
    at.and_then(|at| jiff::Timestamp::try_from(at).ok())
        .map(shown::when)
}

fn from_file(path: &str) -> Result<String, Failure> {
    let unread = |error: std::io::Error| {
        Failure::invalid("the file cannot be read")
            .detail("file", path.to_owned())
            .detail("error", error.to_string())
    };
    let mut bytes = Vec::new();
    if path == DASH {
        std::io::stdin()
            .lock()
            .read_to_end(&mut bytes)
            .map_err(unread)?;
    } else {
        bytes = std::fs::read(Path::new(path)).map_err(unread)?;
    }
    String::from_utf8(bytes)
        .map_err(|_| Failure::invalid("the file is not text").detail("file", path.to_owned()))
}

async fn asked(cx: &Cx) -> Result<Text, Failure> {
    cx.out
        .status(Status::Doing, "Paste the license, then press Enter");
    let hidden = crate::system::Hidden::enter()?;
    let (sender, line) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let read = std::io::stdin().lock().read_line(&mut text);
        let _ = sender.send(read.map(|_| text));
    });
    let read = tokio::select! {
        line = line => Some(line),
        _ = tokio::signal::ctrl_c() => None,
    };
    drop(hidden);
    match read {
        None => Ok(Text::Interrupted),
        Some(Ok(Ok(text))) => Ok(Text::Read(text)),
        Some(Ok(Err(error))) => {
            Err(Failure::invalid("standard input cannot be read")
                .detail("error", error.to_string()))
        }
        Some(Err(_)) => Err(Failure::invalid("standard input cannot be read")),
    }
}

async fn text(cx: &Cx, file: Option<&str>) -> Result<Text, Failure> {
    let read = match file {
        Some(path) => Text::Read(from_file(path)?),
        None if std::io::stdin().is_terminal() => asked(cx).await?,
        None => Text::Read(from_file(DASH)?),
    };
    Ok(match read {
        Text::Read(text) => Text::Read(text.trim().to_owned()),
        Text::Interrupted => Text::Interrupted,
    })
}

pub fn license_item(seen: &LicenseSeen) -> View {
    let held = match &seen.licensed {
        Licensed::Held { license, .. } => Some(license),
        _ => None,
    };
    let why = match &seen.licensed {
        Licensed::Rejected { why } => Some(why.words().to_owned()),
        _ => None,
    };
    let fields = vec![
        (
            "Cluster id",
            seen.cluster.as_ref().map(ToString::to_string).into(),
        ),
        ("License", seen.licensed.name().into()),
        ("Why", why.into()),
        (
            "Licensee",
            held.map(|license| license.licensee.clone()).into(),
        ),
        (
            "License id",
            held.map(|license| license.id.to_string()).into(),
        ),
        (
            "Terms",
            held.and_then(|license| license.terms)
                .map(|terms| terms.said().to_owned())
                .into(),
        ),
        (
            "Features",
            held.map(|license| {
                license
                    .features
                    .iter()
                    .map(|feature| feature.name().to_owned())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
            .into(),
        ),
        (
            "Issued",
            held.and_then(|license| when(license.issued)).into(),
        ),
        (
            "Expires",
            held.and_then(|license| when(license.expires)).into(),
        ),
        (
            "Days of grace",
            held.map(|license| license.grace.to_string()).into(),
        ),
        (
            "Bound to",
            held.map(|license| {
                license
                    .cluster
                    .as_ref()
                    .map_or_else(|| "any cluster".to_owned(), ToString::to_string)
            })
            .into(),
        ),
    ];
    View::Item(Item { fields })
}

pub fn size(node: &NodeSize) -> String {
    let mut said = vec![node.kind.name().to_owned()];
    if let Some(cpus) = node.cpus {
        said.push(shown::processors(u64::from(cpus)));
    }
    if let Some(memory) = node.memory {
        said.push(shown::bytes(memory.get()));
    }
    said.join(", ")
}

fn report_item(report: &UsageReport) -> View {
    let held = match &report.license {
        ReportLicense::Held {
            id,
            licensee,
            features,
            ..
        } => Some((id, licensee, features)),
        _ => None,
    };
    let fields = vec![
        ("Format", report.format.to_string().into()),
        ("Cluster id", report.cluster.to_string().into()),
        ("Release", report.release.clone().into()),
        ("Commit", report.commit.clone().into()),
        ("Sent", when(report.sent).into()),
        ("License", report.license.name().into()),
        (
            "Licensee",
            held.map(|(_, licensee, _)| licensee.clone()).into(),
        ),
        ("License id", held.map(|(id, _, _)| id.to_string()).into()),
        (
            "Features",
            held.map(|(_, _, features)| {
                features
                    .iter()
                    .map(|feature| feature.name().to_owned())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
            .into(),
        ),
        ("Control nodes", report.controls.to_string().into()),
        ("Workers", report.workers.to_string().into()),
        ("Ingress nodes", report.ingress.to_string().into()),
        (
            "Nodes",
            report.nodes.iter().map(size).collect::<Vec<_>>().into(),
        ),
        ("Worker processors", report.worker_cpus.to_string().into()),
        (
            "Worker memory",
            shown::bytes(report.worker_memory.get()).into(),
        ),
        ("Machines", report.machines.to_string().into()),
        ("Machine processors", report.machine_cpus.to_string().into()),
        (
            "Machine memory",
            shown::bytes(report.machine_memory.get()).into(),
        ),
        ("Disks", report.disks.to_string().into()),
        ("Networks", report.networks.to_string().into()),
        ("Points", report.points.to_string().into()),
    ];
    View::Item(Item { fields })
}

pub fn reporting_view(reporting: &Reporting) -> View {
    let mut column = vec![
        View::Text(reporting.because.words().to_owned()),
        View::Text(match when(reporting.last) {
            Some(last) => format!("The last report was sent at {last}."),
            None => {
                "The control node that leads has sent no report since it began to lead.".to_owned()
            }
        }),
    ];
    if let Some(next) = &reporting.next {
        column.push(View::Text(
            if reporting.sent {
                "The next report, as it would be sent now:"
            } else {
                "The report, as it would be sent now if reports were on:"
            }
            .to_owned(),
        ));
        column.push(report_item(next));
    }
    View::Column(column)
}

impl License {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        match self {
            Self::Install(command) => {
                let Text::Read(text) = text(cx, command.file.as_deref()).await? else {
                    return Ok(INTERRUPTED);
                };
                let seen = cx.client().await?.license().install(text).await?;
                cx.out.answer(answer(&seen), license_item(&seen));
            }
            Self::Get(_) => {
                let seen = cx.client().await?.license().get().await?;
                cx.out.answer(answer(&seen), license_item(&seen));
            }
            Self::Remove(_) => {
                let seen = cx.client().await?.license().remove().await?;
                cx.out.answer(
                    answer(&seen),
                    View::Text("Removed the license. The cluster has none now.".to_owned()),
                );
            }
        }
        Ok(0)
    }
}

impl UsageReports {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let reporting = cx.client().await?.usage_reports().get().await?;
        cx.out
            .answer(answer(&reporting), reporting_view(&reporting));
        Ok(0)
    }
}

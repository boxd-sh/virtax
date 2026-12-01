mod account;
mod api;
mod certificates;
mod cluster;
mod completion;
mod cx;
mod failure;
mod files;
mod gateways;
mod inside;
mod json;
mod machine;
mod making;
mod names;
mod out;
mod ports;
mod secrets;
mod services;
mod shown;
mod storage;
mod words;

use std::process::ExitCode;

use clap::error::ErrorKind;
use clap::{ArgAction, CommandFactory, Parser, Subcommand};

use crate::cx::Cx;
use crate::failure::Failure;
use crate::out::Out;

pub type Ran = Result<u8, Failure>;

#[derive(Parser)]
#[command(
    name = "vx",
    about = "Use a virtax cluster's control API",
    disable_help_flag = true,
    disable_help_subcommand = true,
    disable_version_flag = true,
    propagate_version = false,
    subcommand_required = false
)]
pub struct Vx {
    #[arg(
        long,
        global = true,
        help = "print the answer as JSON in place of the view"
    )]
    json: bool,
    #[arg(long, global = true, action = ArgAction::Help, help = "print the usage")]
    help: Option<bool>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    #[command(about = "Sign in to a cluster's API through its console")]
    Login(account::Login),
    #[command(about = "Sign out, ending the session on the cluster and forgetting it here")]
    Logout(account::Logout),
    #[command(about = "Show who is calling the API, and with what")]
    Whoami(account::Whoami),
    #[command(about = "Your API keys", subcommand)]
    Key(account::Key),
    #[command(about = "Print the script that teaches a shell to complete vx")]
    Completion(completion::Completion),
    #[command(about = "The cluster's nodes", subcommand)]
    Node(cluster::Node),
    #[command(about = "The cluster's leader and what happens in it", subcommand)]
    Cluster(cluster::Cluster),
    #[command(about = "Machines, and what reaches inside them", subcommand)]
    Machine(machine::Machine),
    #[command(about = "Disks", subcommand)]
    Disk(storage::Disk),
    #[command(
        about = "Points: a machine's memory and disks at one instant",
        subcommand
    )]
    Point(storage::Point),
    #[command(about = "Networks", subcommand)]
    Network(storage::Network),
    #[command(about = "Public ports", subcommand)]
    Port(ports::Port),
    #[command(about = "SSH gateways", subcommand)]
    Gateway(gateways::Gateway),
    #[command(
        about = "Hosts: machines reached from the outside by a name in DNS",
        subcommand
    )]
    Host(names::Host),
    #[command(about = "Zones the cluster answers DNS for", subcommand)]
    Zone(names::Zone),
    #[command(about = "Certificates that hosts show", subcommand)]
    Certificate(certificates::Certificate),
    #[command(about = "Issuers of certificates", subcommand)]
    Issuer(certificates::Issuer),
    #[command(about = "Ranges of outside addresses", subcommand)]
    Range(ports::Range),
    #[command(about = "Secrets and the stores that keep them", subcommand)]
    Secret(secrets::Secret),
    #[command(about = "The host services every worker runs", subcommand)]
    HostService(services::HostService),
    #[command(about = "The guest services a machine can be given", subcommand)]
    GuestService(services::GuestService),
}

impl Command {
    async fn run(self, cx: &mut Cx) -> Ran {
        match self {
            Self::Login(command) => command.run(cx).await,
            Self::Logout(command) => command.run(cx).await,
            Self::Whoami(command) => command.run(cx).await,
            Self::Key(command) => command.run(cx).await,
            Self::Completion(command) => command.run(cx).await,
            Self::Node(command) => command.run(cx).await,
            Self::Cluster(command) => command.run(cx).await,
            Self::Machine(command) => command.run(cx).await,
            Self::Disk(command) => command.run(cx).await,
            Self::Point(command) => command.run(cx).await,
            Self::Network(command) => command.run(cx).await,
            Self::Port(command) => command.run(cx).await,
            Self::Gateway(command) => command.run(cx).await,
            Self::Host(command) => command.run(cx).await,
            Self::Zone(command) => command.run(cx).await,
            Self::Certificate(command) => command.run(cx).await,
            Self::Issuer(command) => command.run(cx).await,
            Self::Range(command) => command.run(cx).await,
            Self::Secret(command) => command.run(cx).await,
            Self::HostService(command) => command.run(cx).await,
            Self::GuestService(command) => command.run(cx).await,
        }
    }
}

fn unreadable(error: &clap::Error) -> Failure {
    let rendered = error.render().to_string();
    let reason = rendered
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("error: "))
        .unwrap_or("the command line cannot be read")
        .to_owned();
    Failure::invalid(reason)
}

fn main() -> ExitCode {
    completion::complete();
    virtax_program::logs();
    let json = std::env::args()
        .take_while(|argument| argument != "--")
        .any(|argument| argument == "--json");
    let vx = match Vx::try_parse() {
        Ok(vx) => vx,
        Err(error) if matches!(error.kind(), ErrorKind::DisplayHelp) => {
            print!("{}", error.render());
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            Out::new(json).problem(&unreadable(&error));
            return ExitCode::from(failure::Class::Invalid.exit());
        }
    };
    let Some(command) = vx.command else {
        print!("{}", Vx::command().render_help());
        return ExitCode::SUCCESS;
    };
    let mut cx = Cx::new(Out::new(vx.json));
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => {
            cx.out.problem(&Failure::unavailable("vx cannot start"));
            return ExitCode::from(failure::Class::Unavailable.exit());
        }
    };
    match runtime.block_on(command.run(&mut cx)) {
        Ok(code) => ExitCode::from(code),
        Err(failure) => {
            cx.out.problem(&failure);
            ExitCode::from(failure.class.exit())
        }
    }
}

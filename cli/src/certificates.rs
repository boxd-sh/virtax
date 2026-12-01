#![expect(dead_code, reason = "the views wait for the control API's messages")]

use std::collections::BTreeMap;

use clap::{Args, Subcommand};

use crate::Ran;
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::failure::{Class, Failure};
use crate::out::{Item, Status, Table, View};
use crate::shown;
use crate::words::{self, Describe, Filter, Redescribe, SecretRef};

#[derive(Subcommand)]
pub enum Issuer {
    #[command(about = "Show an issuer of certificates")]
    Get(IssuerGet),
    #[command(about = "List the issuers of certificates")]
    List(IssuerList),
}

impl Issuer {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        match self {
            Self::Get(command) => command.run(cx).await,
            Self::List(command) => command.run(cx).await,
        }
    }
}

#[derive(Args)]
pub struct IssuerGet {
    #[arg(help = "the issuer", add = completion::thing(Thing::Issuer))]
    name: String,
}

impl IssuerGet {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct IssuerList {}

impl IssuerList {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Subcommand)]
pub enum Certificate {
    #[command(
        about = "Add a certificate made elsewhere, from a secret that holds it and one that holds its key"
    )]
    Import(Import),
    #[command(
        about = "Have the cluster get a certificate from an issuer, and keep getting it anew"
    )]
    Issue(Issue),
    #[command(about = "Show a certificate")]
    Get(Get),
    #[command(about = "List certificates")]
    List(List),
    #[command(about = "Change a certificate's name, labels or tags")]
    Update(Update),
    #[command(about = "Wait until a certificate is issued")]
    Wait(Wait),
    #[command(about = "Get a certificate anew from its issuer now")]
    Renew(Renew),
    #[command(about = "Remove a certificate that no host shows")]
    Remove(Remove),
}

impl Certificate {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        match self {
            Self::Import(command) => command.run(cx).await,
            Self::Issue(command) => command.run(cx).await,
            Self::Get(command) => command.run(cx).await,
            Self::List(command) => command.run(cx).await,
            Self::Update(command) => command.run(cx).await,
            Self::Wait(command) => command.run(cx).await,
            Self::Renew(command) => command.run(cx).await,
            Self::Remove(command) => command.run(cx).await,
        }
    }
}

#[derive(Args)]
pub struct Import {
    #[arg(
        value_parser = words::secret,
        add = completion::secret_word(),
        help = "the secret that holds the certificate, in PEM, STORE/SECRET"
    )]
    certificate: SecretRef,
    #[arg(
        value_parser = words::secret,
        add = completion::secret_word(),
        help = "the secret that holds its key, in PEM, STORE/SECRET"
    )]
    key: SecretRef,
    #[command(flatten)]
    describe: Describe,
}

impl Import {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Issue {
    #[arg(help = "the issuer", add = completion::thing(Thing::Issuer))]
    issuer: String,
    #[arg(help = "each name in DNS it covers")]
    hostnames: Vec<String>,
    #[command(flatten)]
    describe: Describe,
}

impl Issue {
    async fn run(self, cx: &mut Cx) -> Ran {
        if self.hostnames.is_empty() {
            return Err(Failure::invalid("give at least one name in DNS"));
        }
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Get {
    #[arg(help = "the certificate", add = completion::thing(Thing::Certificate))]
    id: String,
}

impl Get {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct List {
    #[command(flatten)]
    filter: Filter,
    #[arg(
        long,
        help = "only those from this issuer",
        add = completion::thing(Thing::Issuer)
    )]
    issuer: Option<String>,
    #[arg(long, help = "only those that cover this name in DNS")]
    covering: Option<String>,
}

impl List {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Update {
    #[arg(help = "the certificate", add = completion::thing(Thing::Certificate))]
    id: String,
    #[command(flatten)]
    redescribe: Redescribe,
}

impl Update {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Wait {
    #[arg(help = "the certificate", add = completion::thing(Thing::Certificate))]
    id: String,
}

impl Wait {
    async fn run(self, cx: &mut Cx) -> Ran {
        cx.out.status(
            Status::Doing,
            &format!("Waiting for the certificate {}…", self.id),
        );
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Renew {
    #[arg(help = "the certificate", add = completion::thing(Thing::Certificate))]
    id: String,
}

impl Renew {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Remove {
    #[arg(help = "the certificate", add = completion::thing(Thing::Certificate))]
    id: String,
}

impl Remove {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

fn unwired() -> Failure {
    Failure::unavailable("not wired to the API yet")
}

pub enum IssuerKind {
    Ca {
        days: Option<u32>,
    },
    Acme {
        directory: String,
        email: Option<String>,
        challenge: String,
    },
}

pub struct IssuerSeen {
    pub name: String,
    pub kind: IssuerKind,
}

const DAYS: u32 = 90;

impl IssuerKind {
    fn word(&self) -> &'static str {
        match self {
            Self::Ca { .. } => "ca",
            Self::Acme { .. } => "acme",
        }
    }
}

pub fn issuer_item(issuer: &IssuerSeen, default: bool) -> View {
    let (directory, email, challenge, days) = match &issuer.kind {
        IssuerKind::Acme {
            directory,
            email,
            challenge,
        } => (
            Some(directory.clone()),
            email.clone(),
            Some(challenge.clone()),
            None,
        ),
        IssuerKind::Ca { days } => (None, None, None, Some(days.unwrap_or(DAYS).to_string())),
    };
    View::Item(Item {
        fields: vec![
            ("Name", issuer.name.clone().into()),
            ("Kind", issuer.kind.word().into()),
            ("Directory", directory.into()),
            ("Email", email.into()),
            ("Challenge", challenge.into()),
            ("Days", days.into()),
            ("Default", shown::yes(default).into()),
        ],
    })
}

pub fn issuer_table(issuers: &[IssuerSeen], default: Option<&str>) -> View {
    View::Table(Table {
        headings: vec!["NAME", "KIND", "DEFAULT", "FROM"],
        rows: issuers
            .iter()
            .map(|issuer| {
                let from = match &issuer.kind {
                    IssuerKind::Acme { directory, .. } => directory.clone(),
                    IssuerKind::Ca { .. } => "its own certificate".to_owned(),
                };
                let is_default = default == Some(issuer.name.as_str());
                vec![
                    issuer.name.clone().into(),
                    issuer.kind.word().into(),
                    if is_default { "yes" } else { "" }.into(),
                    from.into(),
                ]
            })
            .collect(),
        empty: "No issuers.",
    })
}

pub enum Source {
    Issuer(String),
    Secrets {
        certificate: SecretRef,
        key: SecretRef,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Pending,
    Issued,
    Failed,
    Expired,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Issued => "issued",
            Self::Failed => "failed",
            Self::Expired => "expired",
        }
    }
}

pub struct CertificateSeen {
    pub id: String,
    pub name: Option<String>,
    pub hostnames: Vec<String>,
    pub source: Source,
    pub state: State,
    pub why: Option<String>,
    pub expires: Option<jiff::Timestamp>,
    pub labels: BTreeMap<String, String>,
    pub tags: Vec<String>,
}

fn source(certificate: &CertificateSeen) -> String {
    match &certificate.source {
        Source::Issuer(issuer) => format!("the issuer {issuer}"),
        Source::Secrets { certificate, key } => format!(
            "the secrets {} and {}",
            shown::secret_word(certificate),
            shown::secret_word(key)
        ),
    }
}

pub fn certificate_item(certificate: &CertificateSeen) -> View {
    View::Item(Item {
        fields: vec![
            ("ID", certificate.id.clone().into()),
            ("Name", certificate.name.clone().into()),
            ("Hostnames", certificate.hostnames.clone().into()),
            ("From", source(certificate).into()),
            ("State", certificate.state.word().into()),
            ("Why", certificate.why.clone().into()),
            ("Expires", certificate.expires.map(shown::when).into()),
            ("Labels", shown::labelled(&certificate.labels).into()),
            ("Tags", certificate.tags.clone().into()),
        ],
    })
}

pub fn certificate_table(certificates: &[CertificateSeen]) -> View {
    View::Table(Table {
        headings: vec!["ID", "HOSTNAMES", "STATE", "EXPIRES", "NAME"],
        rows: certificates
            .iter()
            .map(|certificate| {
                vec![
                    certificate.id.clone().into(),
                    certificate.hostnames.clone().into(),
                    certificate.state.word().into(),
                    certificate.expires.map(shown::when).into(),
                    certificate.name.clone().into(),
                ]
            })
            .collect(),
        empty: "No certificates.",
    })
}

pub fn not_issued(certificate: &CertificateSeen) -> Option<Failure> {
    match certificate.state {
        State::Pending | State::Issued => None,
        State::Failed | State::Expired => {
            let failure = Failure::new(Class::Conflict, "the certificate was not issued")
                .detail("certificate", certificate.id.clone())
                .detail("state", certificate.state.word());
            Some(match &certificate.why {
                Some(why) => failure.detail("why", why.clone()),
                None => failure,
            })
        }
    }
}

pub fn issued(certificate: &CertificateSeen) -> View {
    View::Text(format!(
        "The certificate {} is issued, until {}.",
        certificate.id,
        certificate.expires.map(shown::when).unwrap_or_default()
    ))
}

pub fn renewing(id: &str) -> View {
    View::Text(format!("The certificate {id} is being got anew."))
}

pub fn removed(id: &str) -> View {
    View::Text(format!("Removed the certificate {id}."))
}

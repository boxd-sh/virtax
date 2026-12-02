use std::collections::BTreeMap;

use clap::{Args, Subcommand};

use virtax_cluster::proto as cluster;
use virtax_control_api::{certificate as api, issuer as issuers};

use crate::Ran;
use crate::about;
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::failure::{Class, Failure};
use crate::json;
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
        let control = cx.control().await?;
        let answer = control
            .issuer
            .get(issuers::GetRequest { issuer: self.name })
            .await?
            .into_inner();
        let issuer = issuer_seen(&answer.issuer.clone().unwrap_or_default());
        cx.out.answer(
            json::of(&answer, "virtax.control.issuer.GetAnswer"),
            issuer_item(&issuer, answer.default),
        );
        Ok(0)
    }
}

#[derive(Args)]
pub struct IssuerList {}

impl IssuerList {
    async fn run(self, cx: &mut Cx) -> Ran {
        let control = cx.control().await?;
        let answer = control
            .issuer
            .list(issuers::ListRequest {})
            .await?
            .into_inner();
        let seen: Vec<IssuerSeen> = answer.issuers.iter().map(issuer_seen).collect();
        cx.out.answer(
            json::of(&answer, "virtax.control.issuer.ListAnswer"),
            issuer_table(&seen, answer.default.as_deref()),
        );
        Ok(0)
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
        let request = api::GivenRequest {
            certificate: Some(about::secret_ref(&self.certificate)),
            key: Some(about::secret_ref(&self.key)),
            described: Some(about::described(&self.describe)),
        };
        let control = cx.control().await?;
        let certificate = control.certificate.given(request).await?.into_inner();
        cx.out.answer(
            json::of(&certificate, CERTIFICATE),
            certificate_item(&certificate_seen(&certificate)),
        );
        Ok(0)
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
        let request = api::IssueRequest {
            hostnames: self.hostnames,
            issuer: self.issuer,
            described: Some(about::described(&self.describe)),
        };
        let control = cx.control().await?;
        let certificate = control.certificate.issue(request).await?.into_inner();
        cx.out.answer(
            json::of(&certificate, CERTIFICATE),
            certificate_item(&certificate_seen(&certificate)),
        );
        Ok(0)
    }
}

#[derive(Args)]
pub struct Get {
    #[arg(help = "the certificate", add = completion::thing(Thing::Certificate))]
    id: String,
}

impl Get {
    async fn run(self, cx: &mut Cx) -> Ran {
        let control = cx.control().await?;
        let certificate = control
            .certificate
            .get(api::GetRequest {
                certificate: self.id,
            })
            .await?
            .into_inner();
        cx.out.answer(
            json::of(&certificate, CERTIFICATE),
            certificate_item(&certificate_seen(&certificate)),
        );
        Ok(0)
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
        let request = api::ListRequest {
            issuer: self.issuer,
            covering: self.covering,
            matching: Some(about::matching(&self.filter)),
        };
        let control = cx.control().await?;
        let answer = control.certificate.list(request).await?.into_inner();
        let seen: Vec<CertificateSeen> = answer.certificates.iter().map(certificate_seen).collect();
        cx.out.answer(
            json::of(&answer, "virtax.control.certificate.ListAnswer"),
            certificate_table(&seen),
        );
        Ok(0)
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
        let request = api::UpdateRequest {
            certificate: self.id,
            described: Some(about::redescribed(&self.redescribe)),
        };
        let control = cx.control().await?;
        let certificate = control.certificate.update(request).await?.into_inner();
        cx.out.answer(
            json::of(&certificate, CERTIFICATE),
            certificate_item(&certificate_seen(&certificate)),
        );
        Ok(0)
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
        let control = cx.control().await?;
        let request = api::ReadyRequest {
            certificate: self.id,
        };
        let certificates = control.certificate.clone();
        let certificate = tokio::select! {
            certificate = crate::again::asked_again(|| { let mut asked = certificates.clone(); let request = request.clone(); async move { asked.ready(request).await } }) => certificate?,
            _ = tokio::signal::ctrl_c() => return Ok(INTERRUPTED),
        };
        let seen = certificate_seen(&certificate);
        if let Some(failure) = not_issued(&seen) {
            return Err(failure);
        }
        cx.out
            .answer(json::of(&certificate, CERTIFICATE), issued(&seen));
        Ok(0)
    }
}

#[derive(Args)]
pub struct Renew {
    #[arg(help = "the certificate", add = completion::thing(Thing::Certificate))]
    id: String,
}

impl Renew {
    async fn run(self, cx: &mut Cx) -> Ran {
        let control = cx.control().await?;
        let certificate = control
            .certificate
            .renew(api::RenewRequest {
                certificate: self.id,
            })
            .await?
            .into_inner();
        cx.out.answer(
            json::of(&certificate, CERTIFICATE),
            renewing_of(&certificate_seen(&certificate)),
        );
        Ok(0)
    }
}

#[derive(Args)]
pub struct Remove {
    #[arg(help = "the certificate", add = completion::thing(Thing::Certificate))]
    id: String,
}

impl Remove {
    async fn run(self, cx: &mut Cx) -> Ran {
        let control = cx.control().await?;
        let answer = control
            .certificate
            .remove(api::RemoveRequest {
                certificate: self.id,
            })
            .await?
            .into_inner();
        cx.out.answer(
            json::of(&answer, "virtax.control.certificate.RemoveAnswer"),
            removed(&answer.removed),
        );
        Ok(0)
    }
}

const CERTIFICATE: &str = "virtax.cluster.Certificate";
const INTERRUPTED: u8 = 130;

fn issuer_seen(issuer: &cluster::IssuerSeen) -> IssuerSeen {
    use cluster::issuer_seen::Kind;
    match &issuer.kind {
        Some(Kind::Ca(ca)) => IssuerSeen {
            name: ca.name.clone(),
            kind: IssuerKind::Ca { days: ca.days },
        },
        Some(Kind::Acme(acme)) => IssuerSeen {
            name: acme.name.clone(),
            kind: IssuerKind::Acme {
                directory: acme.directory.clone(),
                email: acme.email.clone(),
                challenges: acme
                    .challenges()
                    .chain(acme.challenges.is_empty().then(|| acme.challenge()))
                    .map(|challenge| match challenge {
                        cluster::Challenge::Http01 => "http-01",
                        cluster::Challenge::Dns01 => "dns-01",
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
            },
        },
        None => IssuerSeen {
            name: String::new(),
            kind: IssuerKind::Ca { days: None },
        },
    }
}

fn certificate_seen(certificate: &cluster::Certificate) -> CertificateSeen {
    use cluster::certificate::{Source as From, State as Is};
    CertificateSeen {
        id: certificate.id.clone(),
        name: about::named(&certificate.name),
        hostnames: certificate.hostnames.clone(),
        source: match &certificate.source {
            Some(From::Secrets(secrets)) => Source::Secrets {
                certificate: about::secret_word(secrets.certificate.as_ref()),
                key: about::secret_word(secrets.key.as_ref()),
            },
            Some(From::Issuer(issuer)) => Source::Issuer(issuer.issuer.clone()),
            None => Source::Issuer(String::new()),
        },
        state: match certificate.state() {
            Is::Pending => State::Pending,
            Is::Issued => State::Issued,
            Is::Failed => State::Failed,
            Is::Expired => State::Expired,
        },
        why: certificate.why.clone(),
        expires: certificate
            .expires
            .as_ref()
            .and_then(|at| jiff::Timestamp::new(at.seconds, at.nanos).ok()),
        labels: about::sorted(&certificate.labels),
        tags: certificate.tags.clone(),
    }
}

fn renewing_of(certificate: &CertificateSeen) -> View {
    renewing(&certificate.id)
}

pub enum IssuerKind {
    Ca {
        days: Option<u32>,
    },
    Acme {
        directory: String,
        email: Option<String>,
        challenges: String,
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
            challenges,
        } => (
            Some(directory.clone()),
            email.clone(),
            Some(challenges.clone()),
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
            ("Challenges", challenge.into()),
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

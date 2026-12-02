use std::collections::BTreeMap;

use clap::{Args, Subcommand};

use serde_json::json;

use crate::Ran;
use crate::about;
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::failure::{Class, Failure};
use crate::json::Json;
use crate::machine::answer;
use crate::making::{described, filtered, redescribed};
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
        let found = cx.client().await?.issuers().get(self.name).await?;
        let issuer = issuer_seen(&found.issuer);
        cx.out
            .answer(answer(&found), issuer_item(&issuer, found.default));
        Ok(0)
    }
}

#[derive(Args)]
pub struct IssuerList {}

impl IssuerList {
    async fn run(self, cx: &mut Cx) -> Ran {
        let listed = cx.client().await?.issuers().list().await?;
        let seen: Vec<IssuerSeen> = listed.issuers.iter().map(issuer_seen).collect();
        let default = listed.default.as_ref().map(|name| name.as_str());
        cx.out.answer(answer(&listed), issuer_table(&seen, default));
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
        let given = cx.client().await?.certificates().given(
            virtax::SecretRef::new(
                self.certificate.store.clone(),
                self.certificate.name.clone(),
            ),
            virtax::SecretRef::new(self.key.store.clone(), self.key.name.clone()),
        );
        let certificate = described!(given, &self.describe).await?;
        cx.out.answer(
            answer(&certificate),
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
        let issue = cx
            .client()
            .await?
            .certificates()
            .issue(self.hostnames)
            .issuer(self.issuer);
        let certificate = described!(issue, &self.describe).await?;
        cx.out.answer(
            answer(&certificate),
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
        let certificate = cx.client().await?.certificates().get(self.id).await?;
        cx.out.answer(
            answer(&certificate),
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
        let mut list = filtered!(cx.client().await?.certificates().list(), &self.filter);
        if let Some(issuer) = self.issuer {
            list = list.issuer(issuer);
        }
        if let Some(covering) = self.covering {
            list = list.covering(covering);
        }
        let certificates = list.await?;
        let seen: Vec<CertificateSeen> = certificates.iter().map(certificate_seen).collect();
        cx.out.answer(
            Json::from(json!({ "certificates": answer(&certificates).value() })),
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
        let update = cx.client().await?.certificate(self.id).update();
        let certificate = redescribed!(update, &self.redescribe).await?;
        cx.out.answer(
            answer(&certificate),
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
        let waited = cx.client().await?.certificate(self.id);
        let certificate = tokio::select! {
            certificate = crate::again::asked_again_sdk(|| { let waited = waited.clone(); async move { waited.ready().await } }) => certificate?,
            _ = tokio::signal::ctrl_c() => return Ok(INTERRUPTED),
        };
        let seen = certificate_seen(&certificate);
        if let Some(failure) = not_issued(&seen) {
            return Err(failure);
        }
        cx.out.answer(answer(&certificate), issued(&seen));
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
        let certificate = cx.client().await?.certificate(self.id).renew().await?;
        cx.out.answer(
            answer(&certificate),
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
        let gone = cx.client().await?.certificate(self.id).remove().await?;
        cx.out.answer(
            Json::from(json!({ "removed": gone.as_str() })),
            removed(gone.as_str()),
        );
        Ok(0)
    }
}

const INTERRUPTED: u8 = 130;

fn issuer_seen(issuer: &virtax::Issuer) -> IssuerSeen {
    match issuer {
        virtax::Issuer::Ca(ca) => IssuerSeen {
            name: ca.name.to_string(),
            kind: IssuerKind::Ca { days: ca.days },
        },
        virtax::Issuer::Acme(acme) => IssuerSeen {
            name: acme.name.to_string(),
            kind: IssuerKind::Acme {
                directory: acme.directory.clone(),
                email: acme.email.clone(),
                challenges: acme
                    .challenges
                    .iter()
                    .map(|challenge| challenge.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            },
        },
    }
}

fn certificate_seen(certificate: &virtax::Certificate) -> CertificateSeen {
    CertificateSeen {
        id: certificate.id.to_string(),
        name: about::named(&certificate.name),
        hostnames: certificate.hostnames.clone(),
        source: match &certificate.source {
            Some(virtax::CertificateSource::Secrets { certificate, key }) => Source::Secrets {
                certificate: SecretRef {
                    store: certificate.store.to_string(),
                    name: certificate.name.clone(),
                },
                key: SecretRef {
                    store: key.store.to_string(),
                    name: key.name.clone(),
                },
            },
            Some(virtax::CertificateSource::Issuer { issuer }) => {
                Source::Issuer(issuer.to_string())
            }
            None => Source::Issuer(String::new()),
        },
        state: match certificate.state {
            virtax::CertificateState::Pending => State::Pending,
            virtax::CertificateState::Issued => State::Issued,
            virtax::CertificateState::Failed => State::Failed,
            _ => State::Expired,
        },
        why: certificate.why.clone(),
        expires: crate::machine::moment(certificate.expires),
        labels: certificate.labels.clone(),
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

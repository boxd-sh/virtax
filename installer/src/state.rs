use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, KeyPair, KeyUsagePurpose,
    PublicKeyData,
};

use crate::failure::{Failure, Lack};

const SEALING_KEY: &str = "kek";
const NODE_KEY: &str = "node-key";
const CERTIFICATE: &str = "ca.pem";
const AUTHORITY_KEY: &str = "ca-key.pem";
const API_KEY: &str = "api-key";

#[derive(Debug, Clone)]
pub struct ClusterState {
    dir: PathBuf,
    pub kek: String,
    pub node_key: String,
    pub ca_cert_pem: Option<String>,
    pub ca_key_pem: Option<String>,
    pub api_key: Option<String>,
}

/// The steps the state is written with: each file is made with its mode from
/// the start and is on disk before the next step.
pub trait Steps {
    fn create_dir(&self, path: &Path) -> io::Result<()>;
    fn create_file(&self, path: &Path, bytes: &[u8]) -> io::Result<()>;
    fn sync_dir(&self, path: &Path) -> io::Result<()>;
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
}

pub struct Disk;

impl Steps for Disk {
    fn create_dir(&self, path: &Path) -> io::Result<()> {
        fs::DirBuilder::new().mode(0o700).create(path)
    }

    fn create_file(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(bytes)?;
        file.sync_all()
    }

    fn sync_dir(&self, path: &Path) -> io::Result<()> {
        fs::File::open(path)?.sync_all()
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }
}

enum Look {
    Missing,
    Empty,
    There,
}

fn look(dir: &Path) -> Result<Look> {
    match fs::read_dir(dir) {
        Ok(mut entries) => Ok(match entries.next() {
            None => Look::Empty,
            Some(_) => Look::There,
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Look::Missing),
        Err(error) => {
            Err(error).with_context(|| format!("failed to read state directory {}", dir.display()))
        }
    }
}

/// What a secret of the state reads as: a key of 64 hex characters, or
/// nothing that counts as one.
fn secret(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let key = text.trim();
    (key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| key.to_owned())
}

enum Authority {
    Absent,
    Whole { certificate: String, key: String },
    NotWhole,
}

fn authority(dir: &Path) -> Authority {
    let (certificate, key) = (dir.join(CERTIFICATE), dir.join(AUTHORITY_KEY));
    match (certificate.exists(), key.exists()) {
        (false, false) => Authority::Absent,
        (true, true) => match (fs::read_to_string(&certificate), fs::read_to_string(&key)) {
            (Ok(certificate), Ok(key)) if belong_together(&certificate, &key) => {
                Authority::Whole { certificate, key }
            }
            _ => Authority::NotWhole,
        },
        _ => Authority::NotWhole,
    }
}

/// Whether `certificate` is one PEM certificate whose public key is the one of
/// the PEM key `key`.
fn belong_together(certificate: &str, key: &str) -> bool {
    let Ok((_, pem)) = x509_parser::pem::parse_x509_pem(certificate.as_bytes()) else {
        return false;
    };
    if pem.label != "CERTIFICATE" {
        return false;
    }
    let Ok(parsed) = pem.parse_x509() else {
        return false;
    };
    let Ok(pair) = KeyPair::from_pem(key) else {
        return false;
    };
    parsed.tbs_certificate.subject_pki.raw == pair.subject_public_key_info().as_slice()
}

impl ClusterState {
    pub fn load_or_init(dir: &Path, need_default_ca: bool) -> Result<Self> {
        Self::load_or_make(dir, need_default_ca, &Disk)
    }

    /// The state in `dir`: made whole at once when it is missing or empty,
    /// refused when it is there and not whole, nothing written then.
    pub fn load_or_make(dir: &Path, need_default_ca: bool, steps: &dyn Steps) -> Result<Self> {
        match look(dir)? {
            Look::Missing | Look::Empty => make(dir, need_default_ca, steps)?,
            Look::There => {}
        }
        let kek = secret(&dir.join(SEALING_KEY));
        let node_key = secret(&dir.join(NODE_KEY));
        let found = authority(dir);
        let mut lacks = Vec::new();
        if kek.is_none() {
            lacks.push(Lack::SealingKey);
        }
        if node_key.is_none() {
            lacks.push(Lack::NodeKey);
        }
        if need_default_ca && matches!(found, Authority::NotWhole) {
            lacks.push(Lack::Authority);
        }
        let (Some(kek), Some(node_key), true) = (kek, node_key, lacks.is_empty()) else {
            return Err(Failure::StateNotWhole {
                state: dir.to_path_buf(),
                lacks,
            }
            .into());
        };
        let (ca_cert_pem, ca_key_pem) = match (need_default_ca, found) {
            (false, _) => (None, None),
            (true, Authority::Whole { certificate, key }) => (Some(certificate), Some(key)),
            (true, Authority::Absent) => {
                let (certificate, key) = generate_default_ca()?;
                write_whole(steps, dir, AUTHORITY_KEY, key.as_bytes())?;
                write_whole(steps, dir, CERTIFICATE, certificate.as_bytes())?;
                (Some(certificate), Some(key))
            }
            (true, Authority::NotWhole) => unreachable!("an authority not whole is refused above"),
        };

        let api_key_path = dir.join(API_KEY);
        let api_key = if api_key_path.exists() {
            let text = fs::read_to_string(&api_key_path)
                .with_context(|| format!("failed to read {}", api_key_path.display()))?;
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        } else {
            None
        };

        Ok(Self {
            dir: dir.to_path_buf(),
            kek,
            node_key,
            ca_cert_pem,
            ca_key_pem,
            api_key,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn api_key_path(&self) -> PathBuf {
        self.dir.join(API_KEY)
    }

    pub fn save_api_key(&mut self, key: &str) -> Result<()> {
        let trimmed = key.trim();
        write_whole(&Disk, &self.dir, API_KEY, format!("{trimmed}\n").as_bytes())?;
        self.api_key = Some(trimmed.to_owned());
        Ok(())
    }
}

fn parent_of(dir: &Path) -> &Path {
    match dir.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

fn making_prefix(dir: &Path) -> String {
    let name = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "state".to_owned());
    format!(".{name}.making-")
}

/// Makes the state whole beside `dir` and puts it in place as one: a run cut
/// before the rename leaves only a making beside it, which no run reads as a
/// state and the next making removes.
fn make(dir: &Path, need_default_ca: bool, steps: &dyn Steps) -> Result<()> {
    let parent = parent_of(dir);
    fs::create_dir_all(parent)
        .with_context(|| format!("failed to create directory {}", parent.display()))?;
    let prefix = making_prefix(dir);
    for entry in fs::read_dir(parent)
        .with_context(|| format!("failed to read directory {}", parent.display()))?
        .flatten()
    {
        if entry.file_name().to_string_lossy().starts_with(&prefix) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    let making = parent.join(format!("{prefix}{}", random_hex(8)?));
    let made = |what: &str| format!("failed to make the state in {}: {what}", making.display());
    steps
        .create_dir(&making)
        .with_context(|| made("its directory"))?;
    steps
        .create_file(
            &making.join(SEALING_KEY),
            format!("{}\n", random_hex(32)?).as_bytes(),
        )
        .with_context(|| made(SEALING_KEY))?;
    steps
        .create_file(
            &making.join(NODE_KEY),
            format!("{}\n", random_hex(32)?).as_bytes(),
        )
        .with_context(|| made(NODE_KEY))?;
    if need_default_ca {
        let (certificate, key) = generate_default_ca()?;
        steps
            .create_file(&making.join(AUTHORITY_KEY), key.as_bytes())
            .with_context(|| made(AUTHORITY_KEY))?;
        steps
            .create_file(&making.join(CERTIFICATE), certificate.as_bytes())
            .with_context(|| made(CERTIFICATE))?;
    }
    steps
        .sync_dir(&making)
        .with_context(|| made("syncing it"))?;
    steps
        .rename(&making, dir)
        .with_context(|| format!("failed to put the state in place at {}", dir.display()))?;
    steps
        .sync_dir(parent)
        .with_context(|| format!("failed to sync {}", parent.display()))?;
    Ok(())
}

/// Writes `name` in `dir` whole: made aside with its mode, on disk, renamed
/// over, and the directory's entry on disk.
fn write_whole(steps: &dyn Steps, dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let path = dir.join(name);
    let aside = dir.join(format!(".{name}.new-{}", random_hex(8)?));
    steps
        .create_file(&aside, bytes)
        .with_context(|| format!("failed to write {}", aside.display()))?;
    steps
        .rename(&aside, &path)
        .with_context(|| format!("failed to put {} in place", path.display()))?;
    steps
        .sync_dir(dir)
        .with_context(|| format!("failed to sync {}", dir.display()))?;
    Ok(())
}

fn random_hex(bytes: usize) -> Result<String> {
    let mut random = vec![0u8; bytes];
    getrandom::fill(&mut random).map_err(|error| anyhow::anyhow!("randomness failed: {error}"))?;
    let mut out = String::with_capacity(bytes * 2);
    for byte in random {
        let _ = write!(&mut out, "{byte:02x}");
    }
    Ok(out)
}

fn generate_default_ca() -> Result<(String, String)> {
    let mut params = CertificateParams::default();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, "Virtax Cluster CA");
    params.distinguished_name = dn;
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];

    let key_pair = KeyPair::generate().context("failed to generate CA key pair")?;
    let cert = params
        .self_signed(&key_pair)
        .context("failed to self-sign default cluster CA")?;
    Ok((cert.pem(), key_pair.serialize_pem()))
}

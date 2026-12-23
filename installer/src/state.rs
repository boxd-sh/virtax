use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
#[cfg(unix)]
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
/// Written when a run installs the cluster as a single node: a single node stays one, and a dry run reads it here.
const SINGLE_NODE: &str = "single-node";
const LINKS_FOLLOWED: usize = 40;

#[derive(Debug, Clone)]
pub struct ClusterState {
    dir: PathBuf,
    pub kek: String,
    pub node_key: String,
    pub ca_cert_pem: Option<String>,
    pub ca_key_pem: Option<String>,
    pub api_key: Option<String>,
}

/// The steps the state is written with: a file is created with its mode from
/// the start, and is on disk only once it is synced.
pub trait Steps {
    fn create_dir(&self, path: &Path) -> io::Result<()>;
    fn create_file(&self, path: &Path, bytes: &[u8]) -> io::Result<()>;
    fn sync_file(&self, path: &Path) -> io::Result<()>;
    fn sync_dir(&self, path: &Path) -> io::Result<()>;
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
}

pub struct Disk;

/// A new file that only its owner can read or write, from the moment it is
/// there.
#[cfg(unix)]
pub(crate) fn private_file(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

/// On Windows the file is made empty and given its access list before a
/// byte is written to it.
#[cfg(windows)]
pub(crate) fn private_file(path: &Path) -> io::Result<fs::File> {
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    crate::alone::own_alone(path, crate::alone::Kind::File)?;
    Ok(file)
}

impl Steps for Disk {
    #[cfg(unix)]
    fn create_dir(&self, path: &Path) -> io::Result<()> {
        fs::DirBuilder::new().mode(0o700).create(path)
    }

    #[cfg(windows)]
    fn create_dir(&self, path: &Path) -> io::Result<()> {
        fs::create_dir(path)?;
        crate::alone::own_alone(path, crate::alone::Kind::Directory)
    }

    fn create_file(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        private_file(path)?.write_all(bytes)
    }

    #[cfg(unix)]
    fn sync_file(&self, path: &Path) -> io::Result<()> {
        fs::File::open(path)?.sync_all()
    }

    /// Windows flushes a file only through a handle that may write it.
    #[cfg(windows)]
    fn sync_file(&self, path: &Path) -> io::Result<()> {
        fs::OpenOptions::new().write(true).open(path)?.sync_all()
    }

    #[cfg(unix)]
    fn sync_dir(&self, path: &Path) -> io::Result<()> {
        fs::File::open(path)?.sync_all()
    }

    /// Windows has no directory to sync: each rename is on disk before it
    /// returns ([`crate::alone::rename`]).
    #[cfg(windows)]
    fn sync_dir(&self, _: &Path) -> io::Result<()> {
        Ok(())
    }

    #[cfg(unix)]
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }

    #[cfg(windows)]
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        crate::alone::rename(from, to)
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

/// Where `dir` leads once every link on it is followed: the state is made and
/// read there.
fn followed(dir: &Path) -> Result<PathBuf> {
    let mut path = dir.to_path_buf();
    for _ in 0..LINKS_FOLLOWED {
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let target = fs::read_link(&path)
                    .with_context(|| format!("failed to read the link {}", path.display()))?;
                path = parent_of(&path).join(target);
            }
            _ => return Ok(path),
        }
    }
    anyhow::bail!("{} is a link that leads to no end", dir.display())
}

/// What a run locks: the directory itself.
#[cfg(unix)]
pub(crate) fn lockable(parent: &Path) -> io::Result<fs::File> {
    fs::File::open(parent)
}

/// Windows locks no directory, so a run locks a file in it, there only while
/// a run holds the lock or waits for it: each opens it to be deleted when
/// the last of them closes it. One found while it is being deleted is opened
/// again once it is gone.
#[cfg(windows)]
pub(crate) fn lockable(parent: &Path) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_FLAG_DELETE_ON_CLOSE, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let path = parent.join(".virtax-install.lock");
    let mut tries = 0;
    loop {
        match fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
            .open(&path)
        {
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied && tries < 200 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            opened => return opened,
        }
    }
}

/// The lock every run takes on the directory a state is made in, from before
/// the state is looked at until it is whole or refused: a second run waits.
fn hold(parent: &Path) -> Result<fs::File> {
    let held = lockable(parent)
        .with_context(|| format!("failed to open directory {}", parent.display()))?;
    match held.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => {
            eprintln!(
                "virtax-install: waiting for another run of the installer to let go of {}",
                parent.display()
            );
            held.lock()
                .with_context(|| format!("failed to lock directory {}", parent.display()))?;
        }
        Err(fs::TryLockError::Error(error)) => {
            return Err(error)
                .with_context(|| format!("failed to lock directory {}", parent.display()));
        }
    }
    Ok(held)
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
    Whole {
        certificate: String,
        key: String,
    },
    /// A making cut between its two renames: one of the pair in place, the
    /// other written aside beside it, and the two belong together.
    Cut {
        certificate: String,
        key: String,
        aside: PathBuf,
        to: PathBuf,
    },
    NotWhole,
}

fn asides(dir: &Path, name: &str) -> Vec<PathBuf> {
    let prefix = format!(".{name}.new-");
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .map(|entry| entry.path())
        .collect();
    found.sort();
    found
}

fn authority(dir: &Path) -> Authority {
    let (certificate, key) = (dir.join(CERTIFICATE), dir.join(AUTHORITY_KEY));
    let read = |path: &Path| fs::read_to_string(path).ok();
    match (read(&certificate), read(&key)) {
        (None, None) if !certificate.exists() && !key.exists() => Authority::Absent,
        (Some(certificate), Some(key)) if belong_together(&certificate, &key) => {
            Authority::Whole { certificate, key }
        }
        (Some(certificate), None) if !key.exists() => asides(dir, AUTHORITY_KEY)
            .into_iter()
            .find_map(|aside| {
                let found = read(&aside)?;
                belong_together(&certificate, &found).then(|| Authority::Cut {
                    certificate: certificate.clone(),
                    key: found,
                    aside,
                    to: key.clone(),
                })
            })
            .unwrap_or(Authority::NotWhole),
        (None, Some(found_key)) if !certificate.exists() => asides(dir, CERTIFICATE)
            .into_iter()
            .find_map(|aside| {
                let found = read(&aside)?;
                belong_together(&found, &found_key).then(|| Authority::Cut {
                    certificate: found,
                    key: found_key.clone(),
                    aside,
                    to: certificate.clone(),
                })
            })
            .unwrap_or(Authority::NotWhole),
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
    /// refused when it is there and not whole, nothing written then. One run
    /// at a time looks at it and makes it.
    pub fn load_or_make(dir: &Path, need_default_ca: bool, steps: &dyn Steps) -> Result<Self> {
        let real = followed(dir)?;
        let parent = parent_of(&real);
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
        let _held = hold(parent)?;
        match look(&real)? {
            Look::Missing | Look::Empty => make(&real, need_default_ca, steps)?,
            Look::There => {}
        }
        let kek = secret(&real.join(SEALING_KEY));
        let node_key = secret(&real.join(NODE_KEY));
        let found = match need_default_ca {
            true => authority(&real),
            false => Authority::Absent,
        };
        let mut lacks = Vec::new();
        if kek.is_none() {
            lacks.push(Lack::SealingKey);
        }
        if node_key.is_none() {
            lacks.push(Lack::NodeKey);
        }
        if matches!(found, Authority::NotWhole) {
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
            (
                true,
                Authority::Cut {
                    certificate,
                    key,
                    aside,
                    to,
                },
            ) => {
                steps
                    .rename(&aside, &to)
                    .with_context(|| format!("failed to put {} in place", to.display()))?;
                steps
                    .sync_dir(&real)
                    .with_context(|| format!("failed to sync {}", real.display()))?;
                for stale in asides(&real, AUTHORITY_KEY)
                    .into_iter()
                    .chain(asides(&real, CERTIFICATE))
                {
                    let _ = fs::remove_file(stale);
                }
                (Some(certificate), Some(key))
            }
            (true, Authority::Absent) => {
                let (certificate, key) = generate_default_ca()?;
                make_authority(steps, &real, &certificate, &key)?;
                (Some(certificate), Some(key))
            }
            (true, Authority::NotWhole) => unreachable!("an authority not whole is refused above"),
        };

        let api_key_path = real.join(API_KEY);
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

    /// Whether a run installed this cluster as a single node. A state made before this was written says nothing, so
    /// a dry run cannot tell it of such a cluster; the run tells it from the hosts.
    pub fn was_single_node(&self) -> bool {
        followed(&self.dir).is_ok_and(|real| real.join(SINGLE_NODE).exists())
    }

    /// Says in the state that the cluster is installed as a single node.
    pub fn mark_single_node(&self) -> Result<()> {
        if self.was_single_node() {
            return Ok(());
        }
        let real = followed(&self.dir)?;
        write_whole(
            &Disk,
            &real,
            SINGLE_NODE,
            b"a single node: it takes no more hosts\n",
        )
    }

    /// Takes the single node's mark off the state: a run found no host of it holding a single node.
    pub fn unmark_single_node(&self) -> Result<()> {
        let real = followed(&self.dir)?;
        match fs::remove_file(real.join(SINGLE_NODE)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error)
                .with_context(|| format!("failed to remove {}", real.join(SINGLE_NODE).display())),
        }
    }

    pub fn save_api_key(&mut self, key: &str) -> Result<()> {
        let trimmed = key.trim();
        let real = followed(&self.dir)?;
        write_whole(&Disk, &real, API_KEY, format!("{trimmed}\n").as_bytes())?;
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

/// Makes the state whole beside `dir` and puts it in place as one. Called
/// with the lock held, so a making found beside it is a cut run's and is
/// removed; a making of this run that fails is removed too.
fn make(dir: &Path, need_default_ca: bool, steps: &dyn Steps) -> Result<()> {
    let parent = parent_of(dir);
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
    steps
        .create_dir(&making)
        .with_context(|| format!("failed to make the state in {}", making.display()))?;
    match fill(&making, need_default_ca, steps) {
        Ok(()) => {}
        Err(error) => {
            let _ = fs::remove_dir_all(&making);
            return Err(error);
        }
    }
    if let Err(error) = steps.rename(&making, dir) {
        let _ = fs::remove_dir_all(&making);
        return Err(error)
            .with_context(|| format!("failed to put the state in place at {}", dir.display()));
    }
    steps
        .sync_dir(parent)
        .with_context(|| format!("failed to sync {}", parent.display()))?;
    Ok(())
}

fn fill(making: &Path, need_default_ca: bool, steps: &dyn Steps) -> Result<()> {
    let made = |what: &str| format!("failed to make the state in {}: {what}", making.display());
    let mut files = vec![
        (SEALING_KEY, format!("{}\n", random_hex(32)?)),
        (NODE_KEY, format!("{}\n", random_hex(32)?)),
    ];
    if need_default_ca {
        let (certificate, key) = generate_default_ca()?;
        files.push((AUTHORITY_KEY, key));
        files.push((CERTIFICATE, certificate));
    }
    for (name, bytes) in &files {
        let path = making.join(name);
        steps
            .create_file(&path, bytes.as_bytes())
            .with_context(|| made(name))?;
        steps.sync_file(&path).with_context(|| made(name))?;
    }
    steps.sync_dir(making).with_context(|| made("syncing it"))?;
    Ok(())
}

fn aside(dir: &Path, name: &str) -> Result<PathBuf> {
    Ok(dir.join(format!(".{name}.new-{}", random_hex(8)?)))
}

fn put_aside(steps: &dyn Steps, path: &Path, bytes: &[u8]) -> Result<()> {
    steps
        .create_file(path, bytes)
        .with_context(|| format!("failed to write {}", path.display()))?;
    steps
        .sync_file(path)
        .with_context(|| format!("failed to sync {}", path.display()))?;
    Ok(())
}

/// Makes the authority in a state that is there: both files written aside
/// and on disk first, then put in place one after the other, so that a run
/// cut between the two leaves what the next run finishes.
fn make_authority(steps: &dyn Steps, dir: &Path, certificate: &str, key: &str) -> Result<()> {
    for stale in asides(dir, AUTHORITY_KEY)
        .into_iter()
        .chain(asides(dir, CERTIFICATE))
    {
        let _ = fs::remove_file(stale);
    }
    let (key_aside, certificate_aside) = (aside(dir, AUTHORITY_KEY)?, aside(dir, CERTIFICATE)?);
    put_aside(steps, &key_aside, key.as_bytes())?;
    put_aside(steps, &certificate_aside, certificate.as_bytes())?;
    for (from, name) in [
        (&key_aside, AUTHORITY_KEY),
        (&certificate_aside, CERTIFICATE),
    ] {
        let to = dir.join(name);
        steps
            .rename(from, &to)
            .with_context(|| format!("failed to put {} in place", to.display()))?;
    }
    steps
        .sync_dir(dir)
        .with_context(|| format!("failed to sync {}", dir.display()))?;
    Ok(())
}

/// Writes `name` in `dir` whole: made aside with its mode, on disk, renamed
/// over, and the directory's entry on disk.
pub(crate) fn write_whole(steps: &dyn Steps, dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let path = dir.join(name);
    let aside = aside(dir, name)?;
    put_aside(steps, &aside, bytes)?;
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

pub(crate) fn generate_default_ca() -> Result<(String, String)> {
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
    // rcgen ends a PEM's lines with CRLF on Windows: the state, and every host's copy of it, is the same on every
    // system, and a run compares the two.
    let lf = |pem: String| pem.replace("\r\n", "\n");
    Ok((lf(cert.pem()), lf(key_pair.serialize_pem())))
}

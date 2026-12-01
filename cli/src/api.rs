use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::failure::{Class, Failure};

pub const API: &str = "VIRTAX_API";
pub const KEY: &str = "VIRTAX_API_KEY";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Person {
    pub id: String,
    pub email: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub token: String,
    pub person: Person,
    pub until: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Remembered {
    pub api: String,
    pub session: Session,
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn file() -> Option<PathBuf> {
    let base = variable("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| variable("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(base.join("virtax").join("session.json"))
}

pub fn remembered() -> Option<Remembered> {
    let text = fs::read(file()?).ok()?;
    serde_json::from_slice(&text).ok()
}

pub fn remember(remembered: &Remembered) -> Result<(), Failure> {
    let path = file().ok_or_else(|| {
        Failure::unavailable("there is no home directory to remember the session in")
    })?;
    let cannot = |_| {
        Failure::unavailable("the session cannot be remembered")
            .detail("file", path.display().to_string())
    };
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory).map_err(cannot)?;
        let _ = fs::set_permissions(directory, fs::Permissions::from_mode(0o700));
    }
    let text = serde_json::to_vec_pretty(remembered)
        .map_err(|_| Failure::unavailable("the session cannot be remembered"))?;
    let temporary = path.with_extension("json.new");
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temporary)
        .map_err(cannot)?;
    out.write_all(&text).map_err(cannot)?;
    fs::rename(&temporary, &path).map_err(cannot)?;
    Ok(())
}

pub fn forget() {
    if let Some(path) = file() {
        let _ = fs::remove_file(path);
    }
}

pub fn api() -> Result<String, Failure> {
    variable(API)
        .or_else(|| remembered().map(|remembered| remembered.api))
        .ok_or_else(|| Failure::invalid("vx does not know which API to call: sign in with vx login --api NAME, or set VIRTAX_API"))
}

pub fn proof(to: &str) -> Result<String, Failure> {
    if let Some(key) = variable(KEY) {
        return Ok(key);
    }
    let not_signed_in = || {
        Failure::new(
            Class::Forbidden,
            "nothing proves who is calling: sign in with vx login, or set VIRTAX_API_KEY",
        )
        .detail("api", to)
    };
    let remembered = remembered().ok_or_else(not_signed_in)?;
    if remembered.api != to {
        return Err(not_signed_in());
    }
    let ended = remembered
        .session
        .until
        .parse::<jiff::Timestamp>()
        .is_ok_and(|until| until <= jiff::Timestamp::now());
    if ended {
        return Err(Failure::new(
            Class::Forbidden,
            "the session has ended: sign in again with vx login",
        )
        .detail("api", to)
        .detail("person", remembered.session.person.id));
    }
    Ok(remembered.session.token)
}

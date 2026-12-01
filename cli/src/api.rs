use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use virtax_client::{ApiName, Proof};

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
    #[serde(with = "moment")]
    pub until: jiff::Timestamp,
}

mod moment {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(at: &jiff::Timestamp, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(at)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<jiff::Timestamp, D::Error> {
        String::deserialize(from)?.parse().map_err(D::Error::custom)
    }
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

#[expect(dead_code, reason = "vx login calls it")]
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

#[expect(dead_code, reason = "vx logout calls it")]
pub fn forget() {
    if let Some(path) = file() {
        let _ = fs::remove_file(path);
    }
}

pub fn name(word: &str) -> Result<ApiName, String> {
    word.parse().map_err(|_| {
        format!("'{word}' is not an API's name in DNS or an IP address, written without a port")
    })
}

pub fn api() -> Result<ApiName, Failure> {
    let word = variable(API)
        .or_else(|| remembered().map(|remembered| remembered.api))
        .ok_or_else(|| Failure::invalid("vx does not know which API to call: sign in with vx login --api NAME, or set VIRTAX_API"))?;
    name(&word).map_err(Failure::invalid)
}

pub fn proof(to: &ApiName) -> Result<Proof, Failure> {
    if let Some(key) = variable(KEY) {
        return key.parse().map_err(|_| {
            Failure::invalid(format!(
                "the secret in {KEY} is not an API key's secret: it has a character that is not visible ASCII"
            ))
        });
    }
    let not_signed_in = || {
        Failure::new(
            Class::Forbidden,
            "nothing proves who is calling: sign in with vx login, or set VIRTAX_API_KEY",
        )
        .detail("api", to.as_str())
    };
    let remembered = remembered().ok_or_else(not_signed_in)?;
    if remembered.api != to.as_str() {
        return Err(not_signed_in());
    }
    if remembered.session.until <= jiff::Timestamp::now() {
        return Err(Failure::new(
            Class::Forbidden,
            "the session has ended: sign in again with vx login",
        )
        .detail("api", to.as_str())
        .detail("person", remembered.session.person.id));
    }
    remembered
        .session
        .token
        .parse()
        .map_err(|_| not_signed_in())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remembered_session_reads_back() {
        let remembered = Remembered {
            api: "api.example.com".into(),
            session: Session {
                token: "t".into(),
                person: Person {
                    id: "p-1".into(),
                    email: "a@example.com".into(),
                    name: None,
                },
                until: "2026-12-31T00:00:00Z".parse().unwrap(),
            },
        };
        let text = serde_json::to_string(&remembered).unwrap();
        assert!(text.contains("\"until\":\"2026-12-31T00:00:00Z\""));
        let back: Remembered = serde_json::from_str(&text).unwrap();
        assert_eq!(back.session.until, remembered.session.until);
    }
}

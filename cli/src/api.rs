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
    out.set_permissions(fs::Permissions::from_mode(0o600))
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
    api_of(variable(API), remembered())
}

fn api_of(variable: Option<String>, remembered: Option<Remembered>) -> Result<ApiName, Failure> {
    let word = variable
        .or_else(|| remembered.map(|remembered| remembered.api))
        .ok_or_else(|| Failure::invalid("vx does not know which API to call: sign in with vx login --api NAME, or set VIRTAX_API"))?;
    name(&word).map_err(Failure::invalid)
}

pub fn proof(to: &ApiName) -> Result<Proof, Failure> {
    proof_of(to, variable(KEY), remembered(), jiff::Timestamp::now())
}

fn proof_of(
    to: &ApiName,
    key: Option<String>,
    remembered: Option<Remembered>,
    now: jiff::Timestamp,
) -> Result<Proof, Failure> {
    if let Some(key) = key {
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
    let remembered = remembered.ok_or_else(not_signed_in)?;
    if remembered.api != to.as_str() {
        return Err(not_signed_in());
    }
    if remembered.session.until <= now {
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

    fn session() -> Remembered {
        Remembered {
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
        }
    }

    fn at(time: &str) -> jiff::Timestamp {
        time.parse().unwrap()
    }

    #[test]
    fn the_api_is_the_variable_else_the_remembered_one() {
        assert_eq!(
            api_of(Some("10.0.0.1".into()), Some(session()))
                .unwrap()
                .as_str(),
            "10.0.0.1"
        );
        assert_eq!(
            api_of(None, Some(session())).unwrap().as_str(),
            "api.example.com"
        );
        let none = api_of(None, None).unwrap_err();
        assert_eq!(none.class, Class::Invalid);
        assert_eq!(
            none.reason,
            "vx does not know which API to call: sign in with vx login --api NAME, or set VIRTAX_API"
        );
        assert!(
            api_of(Some("api:7400".into()), None)
                .unwrap_err()
                .reason
                .contains("'api:7400'")
        );
    }

    #[test]
    fn a_key_proves_anywhere_and_a_session_only_where_it_was_made() {
        let here: ApiName = "api.example.com".parse().unwrap();
        let there: ApiName = "other.example.com".parse().unwrap();
        let now = at("2026-12-01T00:00:00Z");
        assert!(proof_of(&there, Some("k".into()), None, now).is_ok());
        assert!(proof_of(&here, None, Some(session()), now).is_ok());
        let elsewhere = proof_of(&there, None, Some(session()), now).unwrap_err();
        assert_eq!(elsewhere.class, Class::Forbidden);
        assert_eq!(
            elsewhere.json(),
            serde_json::json!({"failure": "forbidden", "reason": "nothing proves who is calling: sign in with vx login, or set VIRTAX_API_KEY", "api": "other.example.com"})
        );
        let ended = proof_of(&here, None, Some(session()), at("2027-01-01T00:00:00Z")).unwrap_err();
        assert_eq!(
            ended.json(),
            serde_json::json!({"failure": "forbidden", "reason": "the session has ended: sign in again with vx login", "api": "api.example.com", "person": "p-1"})
        );
    }

    #[test]
    fn a_remembered_session_reads_back() {
        let remembered = session();
        let text = serde_json::to_string(&remembered).unwrap();
        assert!(text.contains("\"until\":\"2026-12-31T00:00:00Z\""));
        let back: Remembered = serde_json::from_str(&text).unwrap();
        assert_eq!(back.session.until, remembered.session.until);
    }
}

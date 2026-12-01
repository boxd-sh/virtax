use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Invalid,
    Missing,
    Conflict,
    Exhausted,
    Forbidden,
    Unavailable,
}

impl Class {
    pub fn name(self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::Missing => "missing",
            Self::Conflict => "conflict",
            Self::Exhausted => "exhausted",
            Self::Forbidden => "forbidden",
            Self::Unavailable => "unavailable",
        }
    }

    pub fn exit(self) -> u8 {
        match self {
            Self::Invalid => 2,
            Self::Missing => 3,
            Self::Conflict => 4,
            Self::Exhausted => 5,
            Self::Forbidden => 6,
            Self::Unavailable => 7,
        }
    }

    pub fn of_code(code: tonic::Code) -> Self {
        match code {
            tonic::Code::InvalidArgument | tonic::Code::OutOfRange => Self::Invalid,
            tonic::Code::NotFound => Self::Missing,
            tonic::Code::FailedPrecondition | tonic::Code::AlreadyExists | tonic::Code::Aborted => {
                Self::Conflict
            }
            tonic::Code::ResourceExhausted => Self::Exhausted,
            tonic::Code::PermissionDenied | tonic::Code::Unauthenticated => Self::Forbidden,
            _ => Self::Unavailable,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Failure {
    pub class: Class,
    pub reason: String,
    pub details: Vec<(String, Value)>,
}

impl Failure {
    pub fn new(class: Class, reason: impl Into<String>) -> Self {
        Self {
            class,
            reason: reason.into(),
            details: Vec::new(),
        }
    }

    pub fn invalid(reason: impl Into<String>) -> Self {
        Self::new(Class::Invalid, reason)
    }

    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self::new(Class::Unavailable, reason)
    }

    pub fn unreadable(error: &clap::Error) -> Self {
        let rendered = error.render().to_string();
        let said: Vec<&str> = rendered
            .lines()
            .take_while(|line| !line.trim().is_empty())
            .map(str::trim)
            .collect();
        let said = said.join(" ");
        let reason = said.strip_prefix("error: ").unwrap_or(&said);
        Self::invalid(if reason.is_empty() {
            "the command line cannot be read"
        } else {
            reason
        })
    }

    pub fn detail(mut self, name: impl Into<String>, value: impl Into<Value>) -> Self {
        self.details.push((name.into(), value.into()));
        self
    }

    pub fn json(&self) -> Value {
        let mut fields = Map::new();
        fields.insert("failure".into(), self.class.name().into());
        fields.insert("reason".into(), self.reason.clone().into());
        for (name, value) in &self.details {
            fields.insert(name.clone(), value.clone());
        }
        Value::Object(fields)
    }
}

impl From<tonic::Status> for Failure {
    fn from(status: tonic::Status) -> Self {
        crate::json::failure(&status)
    }
}

#[cfg(test)]
mod tests {
    use clap::{Arg, Command};

    use super::*;

    fn read(words: &[&str]) -> Failure {
        let command = Command::new("vx").subcommand(
            Command::new("get").arg(Arg::new("machine").value_name("MACHINE").required(true)),
        );
        let error = command.try_get_matches_from(words).unwrap_err();
        Failure::unreadable(&error)
    }

    #[test]
    fn an_unreadable_command_line_names_the_word() {
        assert_eq!(
            read(&["vx", "get"]).reason,
            "the following required arguments were not provided: <MACHINE>"
        );
        assert_eq!(
            read(&["vx", "get", "m-1", "--bogus"]).reason,
            "unexpected argument '--bogus' found"
        );
        assert_eq!(
            read(&["vx", "nosuch"]).reason,
            "unrecognized subcommand 'nosuch'"
        );
        assert_eq!(read(&["vx", "get"]).class, Class::Invalid);
    }
}

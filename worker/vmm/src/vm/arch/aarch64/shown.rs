//! What a machine's processors show it of themselves on arm64. Not said yet:
//! empty, which is never compared before a restore.

use std::fmt;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shown;

impl Shown {
    pub fn here() -> anyhow::Result<Self> {
        Ok(Self)
    }

    pub fn lacks(&self, _host: &Self) -> Vec<String> {
        Vec::new()
    }
}

impl fmt::Display for Shown {
    fn fmt(&self, _f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
#[error("what the machine's processors show it cannot be read at {at:?}")]
pub struct NotShown {
    at: String,
}

impl std::str::FromStr for Shown {
    type Err = NotShown;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.is_empty() {
            true => Ok(Self),
            false => Err(NotShown {
                at: text.to_owned(),
            }),
        }
    }
}

//! The failures the installer names as the spec does, printed as a problem:
//! `error: ` and the reason, then each detail on a line of its own.

use std::io::IsTerminal;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Lack {
    SealingKey,
    NodeKey,
    Authority,
}

impl Lack {
    pub fn word(self) -> &'static str {
        match self {
            Self::SealingKey => "sealing-key",
            Self::NodeKey => "node-key",
            Self::Authority => "authority",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    StateNotWhole { state: PathBuf, lacks: Vec<Lack> },
    NotThisCluster { nodes: Vec<String> },
}

impl Failure {
    pub fn reason(&self) -> &'static str {
        match self {
            Self::StateNotWhole { .. } => {
                "the installer's state lacks something it made for this cluster"
            }
            Self::NotThisCluster { .. } => "the state is not the one this cluster was made with",
        }
    }

    pub fn details(&self) -> Vec<(&'static str, String)> {
        match self {
            Self::StateNotWhole { state, lacks } => vec![
                ("state", state.display().to_string()),
                (
                    "lacks",
                    lacks
                        .iter()
                        .map(|lack| lack.word())
                        .collect::<Vec<_>>()
                        .join(", "),
                ),
            ],
            Self::NotThisCluster { nodes } => vec![("nodes", nodes.join(", "))],
        }
    }

    /// The exit of the failure's class: missing 3, conflict 4.
    pub fn exit(&self) -> u8 {
        match self {
            Self::StateNotWhole { .. } => 3,
            Self::NotThisCluster { .. } => 4,
        }
    }

    pub fn problem(&self, styled: bool) -> String {
        let lead = match styled {
            true => "\x1b[1;31merror:\x1b[0m",
            false => "error:",
        };
        let mut text = format!("{lead} {}\n", self.reason());
        for (name, value) in self.details() {
            text.push_str(&format!("  {name}: {value}\n"));
        }
        text
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.reason())
    }
}

impl std::error::Error for Failure {}

/// Whether a problem on standard error is coloured: only on a terminal, and
/// not with NO_COLOR set.
pub fn styled() -> bool {
    std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none()
}

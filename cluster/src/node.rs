use std::fmt;

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
#[serde(transparent)]
pub struct NodeName(String);

impl NodeName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for NodeName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
#[serde(transparent)]
pub struct NodeAddress(String);

impl NodeAddress {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for NodeAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Control {
    pub name: NodeName,
    pub at: NodeAddress,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ingress {
    pub name: NodeName,
    pub at: NodeAddress,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worker {
    pub name: NodeName,
    pub at: NodeAddress,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Learner {
    Ingress(Ingress),
    Worker(Worker),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    Control(Control),
    Learner(Learner),
}

impl Node {
    pub fn name(&self) -> &NodeName {
        match self {
            Self::Control(Control { name, .. })
            | Self::Learner(
                Learner::Ingress(Ingress { name, .. }) | Learner::Worker(Worker { name, .. }),
            ) => name,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Serving;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Draining;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Drained;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Membership {
    Serving(Serving),
    Draining(Draining),
    Drained(Drained),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member<At = Membership> {
    pub node: Learner,
    pub membership: At,
}

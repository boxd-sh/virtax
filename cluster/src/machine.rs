use crate::node::NodeName;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MachineName(String);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BlockName(String);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NetName(String);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MachineAddress(String);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VolumeName(String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub name: BlockName,
    pub volume: VolumeName,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Net {
    pub name: NetName,
    pub address: MachineAddress,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    Kernel,
    Firmware,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Boot {
    pub by: By,
    pub block: BlockName,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocks {
    pub first: Block,
    pub rest: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    pub name: MachineName,
    pub blocks: Blocks,
    pub boot: Boot,
    pub nets: Vec<Net>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Stopped,
    Running,
    Paused,
    Hibernated,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub machine: Machine,
    pub on: NodeName,
    pub phase: Phase,
    pub wanted: Phase,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub machine: MachineName,
    pub wanted: Phase,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transition {
    pub machine: MachineName,
    pub to: Phase,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the boot block is not one of the machine's blocks")]
pub struct NoBootBlock {
    pub block: BlockName,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a machine has this name already")]
pub struct NameTaken {
    pub machine: MachineName,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("no such machine")]
pub struct NoSuchMachine {
    pub machine: MachineName,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the machine cannot do this in the phase it is in")]
pub struct WrongPhase {
    pub phase: Phase,
}

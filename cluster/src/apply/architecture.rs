//! The eighth rules: what a node's host has, what a machine needs of a
//! worker, and whether a worker covers a machine.

use virtax_machine::proto::{Architecture, Has, Lacking, Needs, lacking};

use super::{Applied, Refusal, malformed, model, noted, proto};
use crate::state::{ControlBuilds, State};

/// The architecture of a disk made from an image, or of an efi machine,
/// when the caller says none: the one place the owner's answer to the
/// spec's `architectureNotSaid` drops into. Until it is answered, x86-64,
/// as everything made before the eighth rules is.
pub fn not_said() -> Architecture {
    Architecture::X8664
}

/// What `placed` needs of a worker: x86-64 for a machine made before the
/// eighth rules, which says none.
pub fn needs_of(placed: &proto::Placed) -> Needs {
    placed.needs.unwrap_or(said_none())
}

/// What a machine made from `point` needs of a worker: x86-64 for a point
/// captured before the eighth rules, which says none.
pub fn point_needs_of(point: &model::Point) -> Needs {
    point.needs.unwrap_or(said_none())
}

fn said_none() -> Needs {
    Needs {
        architecture: not_said() as i32,
    }
}

/// What `member` has: x86-64 for a node that has not said.
pub fn has_of(member: &proto::Member) -> Has {
    member.has.unwrap_or(Has {
        architecture: Architecture::X8664 as i32,
    })
}

/// Every key of `needs` that `has` does not cover, in the order the keys
/// are named: none when the worker covers the machine.
pub fn covers(has: Has, needs: Needs) -> Vec<Lacking> {
    let mut lacking = Vec::new();
    if has.architecture != needs.architecture {
        lacking.push(Lacking {
            key: Some(lacking::Key::Architecture(model::ArchitectureLacking {
                has: has.architecture,
                needs: needs.architecture,
            })),
        });
    }
    lacking
}

/// An architecture as the spec writes it.
pub fn word(architecture: Architecture) -> &'static str {
    match architecture {
        Architecture::X8664 => "x86-64",
        Architecture::Arm64 => "arm64",
    }
}

/// The architecture an i32 of the wire names; x86-64 for a number no build
/// knows, as a node of an older build would read it.
pub fn of(number: i32) -> Architecture {
    Architecture::try_from(number).unwrap_or(Architecture::X8664)
}

/// What a machine made from `disk` with `said` needs, judged before it is
/// made: an efi machine of arm64 is refused while virtax has no firmware
/// for it, and a boot disk of another architecture than the machine is
/// refused. `said` is what the change said outright, for an efi machine;
/// `point` the needs of the point it carries on from.
pub fn machine_needs(
    disk: Option<&model::Disk>,
    efi: bool,
    said: Option<i32>,
    point: Option<Needs>,
) -> Result<Needs, Refusal> {
    let of_disk = disk.and_then(|disk| disk.architecture).map(of);
    let architecture = match (point, efi) {
        (Some(needs), _) => of(needs.architecture),
        (None, true) => said.map_or_else(not_said, of),
        (None, false) => match disk {
            Some(disk) if disk.says.is_some() => of_disk.unwrap_or(Architecture::X8664),
            _ => of_disk.unwrap_or_else(not_said),
        },
    };
    if efi && point.is_none() && architecture == Architecture::Arm64 {
        return Err(model::NoFirmwareThere {
            architecture: architecture as i32,
        }
        .into());
    }
    if let (Some(disk), Some(disk_architecture)) = (disk, of_disk)
        && disk_architecture != architecture
    {
        return Err(model::OtherArchitecture {
            disk: disk.id.clone(),
            disk_architecture: disk_architecture as i32,
            machine: architecture as i32,
        }
        .into());
    }
    Ok(Needs {
        architecture: architecture as i32,
    })
}

/// What a node said its host has: a member's, a worker's or an ingress
/// node's, or a control node's. From the eighth rules; a node the cluster
/// does not know is refused.
pub fn has_said(state: &mut State, said: proto::HasSaid) -> Applied {
    let Some(has) = said.has else {
        return Err(malformed("what the node's host has"));
    };
    if let Ok(member) = super::member_at(state, &said.node) {
        if member.has != Some(has) {
            super::in_place(state, &said.node, |member| member.has = Some(has));
        }
        return noted();
    }
    let known = state.table::<ControlBuilds>().get(&said.node).cloned();
    let Some(mut row) = known else {
        return Err(proto::NoSuchNode { node: said.node }.into());
    };
    if row.has != Some(has) {
        row.has = Some(has);
        let Ok(_) = state.put::<ControlBuilds>(row);
    }
    noted()
}

#[cfg(test)]
mod tests;

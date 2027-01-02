//! What the worker that makes disks last said of why each waits, so that its
//! words stand: words another worker put on one of its disks while the
//! cluster held it dead are taken away once the cluster holds it alive, and
//! its own put back, while what it said on its way to the cluster is let
//! arrive.

use std::collections::BTreeMap;
use std::sync::Mutex;

use crate::names::VolumeName;

#[derive(Default)]
pub struct DiskSaid {
    said: Mutex<BTreeMap<VolumeName, Said>>,
}

struct Said {
    /// What this worker last said of the disk: none when it said it no
    /// longer waits.
    why: Option<String>,
    /// What the cluster may still hold while that is on its way: what it
    /// held when this worker began saying, and what this worker said since.
    /// Empty once the cluster was seen to hold `why`.
    passing: Vec<Option<String>>,
}

impl DiskSaid {
    /// This worker says `why` of `disk`, which the cluster holds as `held`.
    pub fn said(&self, disk: &VolumeName, why: Option<String>, held: Option<String>) {
        let mut said = self.lock();
        match said.get_mut(disk) {
            Some(known) => {
                let before = std::mem::replace(&mut known.why, why);
                match known.passing.is_empty() {
                    true => known.passing.push(held),
                    false => known.passing.push(before),
                }
            }
            None => {
                said.insert(
                    disk.clone(),
                    Said {
                        why,
                        passing: vec![held],
                    },
                );
            }
        }
    }

    /// What this worker puts back on `disk`, which the cluster holds as
    /// `held`: its own last words, when the cluster holds other words than
    /// those or any of its own still on their way; none when it holds them.
    /// Words it never said are taken away.
    pub fn put_back(&self, disk: &VolumeName, held: Option<&String>) -> Option<Option<String>> {
        let mut said = self.lock();
        let Some(known) = said.get_mut(disk) else {
            return held.is_some().then_some(None);
        };
        if known.why.as_ref() == held {
            known.passing.clear();
            return None;
        }
        if known.passing.iter().any(|passing| passing.as_ref() == held) {
            return None;
        }
        Some(known.why.clone())
    }

    /// Forgets the disks not among `making`: made, failed, or another's.
    pub fn keep_only<'a>(&self, making: impl IntoIterator<Item = &'a VolumeName>) {
        let keep: std::collections::BTreeSet<&VolumeName> = making.into_iter().collect();
        self.lock().retain(|disk, _| keep.contains(disk));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<VolumeName, Said>> {
        self.said
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests;

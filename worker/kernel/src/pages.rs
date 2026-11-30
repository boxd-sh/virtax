use std::io;

use virtax_machine::Bytes;

use crate::abi;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pages {
    pub from: Bytes,
    pub size: Bytes,
}

pub(crate) fn pages(runs: &[abi::Pages]) -> Vec<Pages> {
    runs.iter()
        .map(|run| Pages {
            from: Bytes(run.from),
            size: Bytes(run.size),
        })
        .collect()
}

pub(crate) enum Listed<F> {
    Runs(Vec<Pages>),
    Failed(F),
}

pub(crate) fn listed<F>(
    mut ask: impl FnMut(&mut [abi::Pages]) -> io::Result<Result<u64, F>>,
) -> io::Result<Listed<F>> {
    let mut capacity = 64;
    loop {
        let mut runs = vec![abi::Pages::default(); capacity];
        let count = match ask(&mut runs)? {
            Ok(count) => usize::try_from(count).map_err(|_| io::ErrorKind::InvalidData)?,
            Err(failure) => return Ok(Listed::Failed(failure)),
        };
        if count <= capacity {
            runs.truncate(count);
            return Ok(Listed::Runs(pages(&runs)));
        }
        capacity = count + count / 8 + 1;
    }
}

pub(crate) fn counted(answer: nix::Result<i32>, count: u64) -> io::Result<u64> {
    match answer {
        Ok(_) | Err(nix::errno::Errno::ENOSPC) => Ok(count),
        Err(other) => Err(other.into()),
    }
}

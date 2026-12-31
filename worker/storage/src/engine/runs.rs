//! Runs of a region's memory as byte ranges `[from, end)`, sorted and
//! joined, for what a bring hands in of a layer.

use virtax_host_module::Pages;

/// The runs of `pages` as ranges, sorted and joined.
pub(super) fn ranges(pages: &[Pages]) -> Vec<(u64, u64)> {
    let mut all: Vec<(u64, u64)> = pages
        .iter()
        .filter(|run| run.size.0 > 0)
        .map(|run| (run.from.0, run.from.0.saturating_add(run.size.0)))
        .collect();
    all.sort_unstable();
    joined(all)
}

fn joined(sorted: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    let mut out: Vec<(u64, u64)> = Vec::with_capacity(sorted.len());
    for (from, end) in sorted {
        match out.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(end),
            _ => out.push((from, end)),
        }
    }
    out
}

/// Every range of `sets`, as one sorted and joined set.
pub(super) fn union(sets: &[Vec<(u64, u64)>]) -> Vec<(u64, u64)> {
    let mut all: Vec<(u64, u64)> = sets.iter().flatten().copied().collect();
    all.sort_unstable();
    joined(all)
}

/// What of `a` lies in `b`; both sorted and joined.
pub(super) fn within(a: &[(u64, u64)], b: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let from = a[i].0.max(b[j].0);
        let end = a[i].1.min(b[j].1);
        if from < end {
            out.push((from, end));
        }
        if a[i].1 < b[j].1 {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

/// What of `a` lies outside `b`; both sorted and joined.
pub(super) fn outside(a: &[(u64, u64)], b: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let mut j = 0;
    for &(from, end) in a {
        let mut at = from;
        while j < b.len() && b[j].1 <= at {
            j += 1;
        }
        let mut k = j;
        while k < b.len() && b[k].0 < end {
            if b[k].0 > at {
                out.push((at, b[k].0));
            }
            at = at.max(b[k].1);
            k += 1;
        }
        if at < end {
            out.push((at, end));
        }
    }
    out
}

/// The parts of `[from, from + len)` that lie in `set`, as offsets from
/// `from` and lengths.
pub(super) fn clipped(set: &[(u64, u64)], from: u64, len: u64) -> Vec<(u64, u64)> {
    let end = from + len;
    let first = set.partition_point(|range| range.1 <= from);
    set[first..]
        .iter()
        .take_while(|range| range.0 < end)
        .map(|range| {
            let lo = range.0.max(from);
            (lo - from, range.1.min(end) - lo)
        })
        .collect()
}

/// The bytes `set` holds.
pub(super) fn bytes(set: &[(u64, u64)]) -> u64 {
    set.iter().map(|(from, end)| end - from).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_lies_within_and_outside_another_set_adds_up_to_the_set() {
        let a = vec![(0, 10), (20, 30), (40, 50)];
        let b = vec![(5, 25), (45, 60)];
        assert_eq!(within(&a, &b), vec![(5, 10), (20, 25), (45, 50)]);
        assert_eq!(outside(&a, &b), vec![(0, 5), (25, 30), (40, 45)]);
        assert_eq!(
            union(&[within(&a, &b), outside(&a, &b)]),
            a,
            "the two parts make the set again"
        );
        assert_eq!(outside(&a, &[]), a);
        assert_eq!(within(&a, &[]), vec![]);
        assert_eq!(outside(&a, &[(0, 100)]), vec![]);
    }

    #[test]
    fn a_span_is_clipped_to_the_set_by_offsets_from_its_start() {
        let set = vec![(4, 8), (12, 20)];
        assert_eq!(clipped(&set, 0, 16), vec![(4, 4), (12, 4)]);
        assert_eq!(clipped(&set, 6, 2), vec![(0, 2)]);
        assert_eq!(clipped(&set, 8, 4), vec![]);
        assert_eq!(clipped(&set, 18, 10), vec![(0, 2)]);
    }

    #[test]
    fn runs_out_of_order_and_touching_are_joined() {
        let run = |from: u64, size: u64| Pages {
            from: virtax_machine::Bytes(from),
            size: virtax_machine::Bytes(size),
        };
        assert_eq!(
            ranges(&[run(8, 4), run(0, 4), run(4, 4), run(20, 0)]),
            vec![(0, 12)]
        );
    }
}

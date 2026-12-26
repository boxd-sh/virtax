//! What a worker keeps free of the file system its local layers are on, one
//! figure for everything that judges by it: the storage server holds its
//! machines' writes while less is free, and the installer's preflight refuses
//! a worker's host that has less (installer:enoughDisk).

/// The least a worker keeps free, whatever the size of the file system.
const LEAST: u64 = 20 << 30;

/// What a worker keeps free of a file system of `total` bytes: 20 GiB, or 2%
/// of it when that is more.
#[must_use]
pub fn kept_free(total: u64) -> u64 {
    LEAST.max(total / 50)
}

#[cfg(test)]
mod tests {
    use super::kept_free;

    #[test]
    fn twenty_gib_or_two_percent_whichever_is_more() {
        assert_eq!(kept_free(72 << 30), 20 << 30);
        assert_eq!(kept_free(1000 << 30), 20 << 30);
        assert_eq!(kept_free(2000 << 30), 40 << 30);
        assert_eq!(kept_free(0), 20 << 30);
    }
}

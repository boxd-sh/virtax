//! A read of the pool that fails is a failure, never an answer that nothing
//! is there: a disk is opened only from what the pool really holds, and a
//! later try opens it.

use super::*;

const SIZE: u64 = 32 * MIB;

/// A pool whose next `failing` reads past a segment's header fail, and
/// that answers every read again after them.
struct NextReadsFail {
    pool: Arc<dyn PoolIo>,
    segment: u64,
    failing: AtomicU64,
}

impl NextReadsFail {
    fn fails(&self, at: u64) -> bool {
        !at.is_multiple_of(self.segment)
            && self
                .failing
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                })
                .is_ok()
    }
}

impl through::Through for NextReadsFail {
    fn inner(&self) -> &dyn PoolIo {
        &*self.pool
    }

    fn read(&self, at: u64, into: &mut [u8]) -> Result<(), PoolFailure> {
        match self.fails(at) {
            true => Err(PoolFailure(String::from("a read the pool did not answer"))),
            false => self.pool.read(at, into),
        }
    }

    fn read_then(&self, at: u64, len: usize, done: ReadDone) {
        match self.fails(at) {
            true => done(Err(PoolFailure(String::from(
                "a read the pool did not answer",
            )))),
            false => self.pool.read_then(at, len, done),
        }
    }
}

through!(NextReadsFail);

/// worker-0 writes the disk through checkpoints, everything flushed and in
/// the pool, and its storage server ends with the disk open. worker-1 opens
/// it while its next `failing` reads past a header fail: the open is
/// refused, and once the pool answers it is tried again and the disk reads
/// as written.
fn opened_while_reads_fail(failing: u64) {
    let place = Place::small();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let first = place.worker("worker-0");
    let disk = first.warm(&volume).expect("warm");
    let mut model = Model::new(SIZE);
    written_through_checkpoints(&first, &mut model, &disk, 3, 40);
    drop(disk);
    assert!(first.stop(), "the server ended");
    drop(first);
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-1"));
    let pool = Arc::new(NextReadsFail {
        pool: place.base(),
        segment: place.segment,
        failing: AtomicU64::new(failing),
    });
    let second = place.worker_on("worker-1", Arc::clone(&pool) as Arc<dyn PoolIo>);
    let disk = match second.warm(&volume) {
        Ok(disk) => {
            assert_eq!(
                failing, 0,
                "no open while the pool fails a read of what it holds"
            );
            disk
        }
        Err(refused) => {
            pool.failing.store(0, Ordering::SeqCst);
            tracing::info!(%refused, "the open was refused while the pool failed reads");
            second
                .warm(&volume)
                .expect("the open tried again once the pool answers")
        }
    };
    model.check(&disk);
    drop(disk);
    let _ = second.stop();
}

#[test]
fn a_disk_opened_while_both_checkpoint_reads_fail_is_refused_and_opens_once_the_pool_answers() {
    opened_while_reads_fail(2);
}

#[test]
fn a_disk_opened_while_every_read_fails_is_refused_and_opens_once_the_pool_answers() {
    opened_while_reads_fail(u64::MAX);
}

#[test]
fn a_disk_opened_while_the_pool_answers_reads_as_written() {
    opened_while_reads_fail(0);
}

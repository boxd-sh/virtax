#include <linux/atomic.h>
#include <linux/delay.h>
#include <linux/highmem.h>
#include <linux/moduleparam.h>
#include <linux/spinlock.h>
#include <linux/kthread.h>
#include <linux/ktime.h>
#include <linux/sched.h>
#include <linux/sched/signal.h>
#include <linux/wait.h>

#include "virtax.h"

static DECLARE_WAIT_QUEUE_HEAD(virtax_away_work_queue);
static DECLARE_WAIT_QUEUE_HEAD(virtax_away_room_queue);
static atomic64_t virtax_away_generation = ATOMIC64_INIT(0);
static atomic_t virtax_away_kicked = ATOMIC_INIT(0);
static atomic_t virtax_away_flushing = ATOMIC_INIT(0);
static struct task_struct *virtax_away_thread;

/*
 * The pages of the slots whose batch is not yet written back, by slot: a
 * slot read meanwhile is copied from its page, never from the file, and a
 * batch whose write-back fails puts its pages back where they were. At most
 * two batches (pending and draining) are kept at once.
 */
#define VIRTAX_KEPT 4096
static DEFINE_SPINLOCK(virtax_kept_lock);
static struct {
	u64 slot;
	struct page *page;
} virtax_kept[VIRTAX_KEPT];

void virtax_kept_add(u64 slot, struct page *page)
{
	u64 at = slot % VIRTAX_KEPT;

	spin_lock(&virtax_kept_lock);
	while (virtax_kept[at].page)
		at = (at + 1) % VIRTAX_KEPT;
	virtax_kept[at].slot = slot;
	virtax_kept[at].page = page;
	spin_unlock(&virtax_kept_lock);
}

static long virtax_kept_find(u64 slot)
{
	u64 at = slot % VIRTAX_KEPT;
	u64 seen;

	for (seen = 0; seen < VIRTAX_KEPT && virtax_kept[at].page; seen++, at = (at + 1) % VIRTAX_KEPT)
		if (virtax_kept[at].slot == slot)
			return at;
	return -1;
}

/* Takes the slot's kept page out, with its reference; NULL when none is kept. */
struct page *virtax_kept_take(u64 slot)
{
	struct page *page = NULL;
	long at;

	spin_lock(&virtax_kept_lock);
	at = virtax_kept_find(slot);
	if (at >= 0) {
		u64 hole = at;
		u64 next = (hole + 1) % VIRTAX_KEPT;

		page = virtax_kept[at].page;
		virtax_kept[at].page = NULL;
		/* Linear probing: move up what would no longer be found past the hole. */
		while (virtax_kept[next].page) {
			u64 home = virtax_kept[next].slot % VIRTAX_KEPT;
			bool moves = hole <= next ? (home <= hole || home > next) : (home <= hole && home > next);

			if (moves) {
				virtax_kept[hole] = virtax_kept[next];
				virtax_kept[next].page = NULL;
				hole = next;
			}
			next = (next + 1) % VIRTAX_KEPT;
		}
	}
	spin_unlock(&virtax_kept_lock);
	return page;
}

/* The slot's kept page with a reference of the caller's own, left kept; NULL when none is kept. */
struct page *virtax_kept_get(u64 slot)
{
	struct page *page = NULL;
	long at;

	spin_lock(&virtax_kept_lock);
	at = virtax_kept_find(slot);
	if (at >= 0) {
		page = virtax_kept[at].page;
		get_page(page);
	}
	spin_unlock(&virtax_kept_lock);
	return page;
}

void virtax_away_report_failed(int failure, u64 pages, u64 restored)
{
	pr_err_ratelimited("virtax_host: writing %llu pages to the put-away file failed (%d): %llu put back in memory, nothing lost; putting away rests a second\n",
			   pages, failure, restored);
}

/* Copies the slot's kept page into `into`; false when none is kept. */
bool virtax_kept_copy(u64 slot, struct page *into)
{
	struct page *page = NULL;
	long at;

	spin_lock(&virtax_kept_lock);
	at = virtax_kept_find(slot);
	if (at >= 0) {
		page = virtax_kept[at].page;
		get_page(page);
	}
	spin_unlock(&virtax_kept_lock);
	if (!page)
		return false;
	copy_highpage(into, page);
	put_page(page);
	return true;
}

#ifdef VIRTAX_TEST_HOOKS
/*
 * For the module's tests: so many next batches' write-backs are taken as
 * failed, as a disk that refused them would make them.
 */
static uint fail_writebacks;
module_param(fail_writebacks, uint, 0600);
MODULE_PARM_DESC(fail_writebacks, "for tests: the next so many batches' write-backs fail");

bool virtax_fail_writeback(void)
{
	uint left = READ_ONCE(fail_writebacks);

	while (left) {
		uint was = cmpxchg(&fail_writebacks, left, left - 1);

		if (was == left)
			return true;
		left = was;
	}
	return false;
}

/*
 * For the module's tests: set to 1, the next batch's finish waits, before it
 * looks at the write-back, until it is set to 0 again; it reads 2 while the
 * finish waits. The batch's entries stay put away meanwhile.
 */
static uint hold_writebacks;
module_param(hold_writebacks, uint, 0600);
MODULE_PARM_DESC(hold_writebacks, "for tests: 1 holds the next batch's finish, reading 2 while held, until set to 0");

void virtax_hold_writeback(void)
{
	if (cmpxchg(&hold_writebacks, 1, 2) != 1)
		return;
	while (READ_ONCE(hold_writebacks) && !kthread_should_stop())
		msleep(1);
}

/*
 * For the module's tests: set to 1, the next unlocked read of the put-away
 * file waits before it reads until it is set to 0 again; it reads 2 while
 * the read waits.
 */
static uint hold_reads;
module_param(hold_reads, uint, 0600);
MODULE_PARM_DESC(hold_reads, "for tests: 1 holds the next unlocked read of the put-away file, reading 2 while held, until set to 0");

void virtax_away_hold_read(void)
{
	if (cmpxchg(&hold_reads, 1, 2) != 1)
		return;
	while (READ_ONCE(hold_reads))
		msleep(1);
}

#else

/* Built without the tests' hooks (VIRTAX_MODULE_TEST_HOOKS): no read is held. */
void virtax_away_hold_read(void)
{
}

/* Built without the tests' hooks (VIRTAX_MODULE_TEST_HOOKS): no write-back is failed or held. */
bool virtax_fail_writeback(void)
{
	return false;
}

void virtax_hold_writeback(void)
{
}

#endif

/*
 * Calls of the module (a write or a layer's fill) waiting for the away
 * thread to make room: while any waits, the thread puts pages away at once,
 * with no settling at the start of a lap and no rest between turns.
 */
static atomic_t virtax_away_writers = ATOMIC_INIT(0);
/* Set when no slot was free; cleared by anything given back (virtax_away_freed). */
static atomic_t virtax_away_full = ATOMIC_INIT(0);

void virtax_away_found_full(void)
{
	atomic_set(&virtax_away_full, 1);
}

void virtax_away_writer_waits(void)
{
	atomic_inc(&virtax_away_writers);
	virtax_away_kick();
}

void virtax_away_writer_done(void)
{
	atomic_dec(&virtax_away_writers);
}

/* Writers wait, and there is a slot to put a page away in. */
bool virtax_away_hurried(void)
{
	return atomic_read(&virtax_away_writers) != 0 && !atomic_read(&virtax_away_full);
}

void virtax_away_kick(void)
{
	atomic_set(&virtax_away_kicked, 1);
	wake_up(&virtax_away_work_queue);
}

void virtax_away_flush_soon(void)
{
	atomic_set(&virtax_away_flushing, 1);
	wake_up(&virtax_away_work_queue);
}

void virtax_away_freed(void)
{
	atomic_set(&virtax_away_full, 0);
	atomic64_inc(&virtax_away_generation);
	if (wq_has_sleeper(&virtax_away_room_queue))
		wake_up_all(&virtax_away_room_queue);
}

u64 virtax_away_seen(void)
{
	return atomic64_read(&virtax_away_generation);
}

int virtax_away_wait(u64 seen)
{
	long waited = wait_event_killable_timeout(virtax_away_room_queue,
						  atomic64_read(&virtax_away_generation) != seen, HZ);

	return waited < 0 ? -EINTR : 0;
}

bool virtax_away_dying(void)
{
	return fatal_signal_pending(current);
}

void virtax_away_pause(void)
{
	cpu_relax();
}

/* A short sleep, for a caller that may sleep and waits for reads on their way. */
void virtax_away_rest(void)
{
	usleep_range(50, 100);
}

u64 virtax_away_now(void)
{
	return ktime_get_ns() / NSEC_PER_MSEC;
}

static int virtax_away_loop(void *unused)
{
	u64 later = 0;

	while (!kthread_should_stop()) {
		if (later) {
			unsigned long until = jiffies + msecs_to_jiffies(later);

			while (!kthread_should_stop() && time_before(jiffies, until)) {
				wait_event_interruptible_timeout(virtax_away_work_queue,
								 kthread_should_stop() ||
									 atomic_read(&virtax_away_flushing) ||
									 virtax_away_hurried(),
								 until - jiffies);
				if (atomic_xchg(&virtax_away_flushing, 0))
					virtax_away_flush();
				if (virtax_away_hurried())
					break;
			}
		} else if (virtax_away_listed()) {
			wait_event_interruptible_timeout(virtax_away_work_queue,
							 kthread_should_stop() || atomic_read(&virtax_away_kicked) ||
								 atomic_read(&virtax_away_flushing),
							 msecs_to_jiffies(20));
		} else {
			wait_event_interruptible(virtax_away_work_queue,
						 kthread_should_stop() || atomic_read(&virtax_away_kicked) ||
							 atomic_read(&virtax_away_flushing));
		}
		atomic_set(&virtax_away_kicked, 0);
		atomic_set(&virtax_away_flushing, 0);
		if (kthread_should_stop())
			break;
		later = virtax_away_work();
		cond_resched();
	}
	return 0;
}

int virtax_away_start(void)
{
	virtax_away_thread = kthread_run(virtax_away_loop, NULL, "virtax-away");
	return IS_ERR(virtax_away_thread) ? PTR_ERR(virtax_away_thread) : 0;
}

void virtax_away_stop(void)
{
	kthread_stop(virtax_away_thread);
}


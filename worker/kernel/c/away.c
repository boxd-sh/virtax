#include <linux/atomic.h>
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
									 atomic_read(&virtax_away_flushing),
								 until - jiffies);
				if (atomic_xchg(&virtax_away_flushing, 0))
					virtax_away_flush();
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


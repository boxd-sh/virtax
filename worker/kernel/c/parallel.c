#include <linux/completion.h>
#include <linux/slab.h>
#include <linux/workqueue.h>

#include "virtax.h"

struct virtax_part {
	struct work_struct work;
	void (*run)(void *context, u32 part, u32 parts);
	void *context;
	u32 part;
	u32 parts;
	atomic_t *left;
	struct completion *done;
};

static void virtax_part_work(struct work_struct *work)
{
	struct virtax_part *part = container_of(work, struct virtax_part, work);

	part->run(part->context, part->part, part->parts);
	if (atomic_dec_and_test(part->left))
		complete(part->done);
}

void virtax_parallel(void (*run)(void *context, u32 part, u32 parts), void *context, u32 parts)
{
	struct virtax_part *work = kcalloc(parts, sizeof(*work), GFP_KERNEL);
	DECLARE_COMPLETION_ONSTACK(done);
	atomic_t left = ATOMIC_INIT(parts);
	u32 part;

	if (!work) {
		for (part = 0; part < parts; part++)
			run(context, part, parts);
		return;
	}
	for (part = 0; part < parts; part++) {
		work[part] = (struct virtax_part){ .run = run, .context = context, .part = part, .parts = parts, .left = &left, .done = &done };
		INIT_WORK(&work[part].work, virtax_part_work);
		queue_work(system_unbound_wq, &work[part].work);
	}
	wait_for_completion(&done);
	kfree(work);
}

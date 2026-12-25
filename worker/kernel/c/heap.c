#include <linux/slab.h>
#include <linux/vmalloc.h>
#include <linux/uaccess.h>

#include "virtax.h"

#ifdef VIRTAX_TEST_HOOKS
/*
 * For the module's tests: while set, the module's heap takes every
 * allocation from vmalloc, which leaves a guard page after it, so that a
 * read past the end of what was allocated faults at once.
 */
static bool vmalloc_heap;
module_param(vmalloc_heap, bool, 0600);
MODULE_PARM_DESC(vmalloc_heap, "for tests: the module's heap allocates from vmalloc while set");
#endif

void *virtax_alloc(size_t size)
{
#ifdef VIRTAX_TEST_HOOKS
	if (READ_ONCE(vmalloc_heap))
		return vzalloc(size);
#endif
	return kvzalloc(size, GFP_KERNEL);
}

void virtax_free(void *pointer)
{
	kvfree(pointer);
}

int virtax_copy_to_user(u64 to, const void *from, size_t size)
{
	return copy_to_user((void __user *)(uintptr_t)to, from, size) ? -EFAULT : 0;
}

#ifdef VIRTAX_TEST_HOOKS
/*
 * For the module's tests: the next so many listings of a layer's runs find
 * no room on the heap for what they gather, as a host short of memory would
 * leave them, and gather a few runs on the stack instead.
 */
static uint refuse_runs_buffer;
module_param(refuse_runs_buffer, uint, 0600);
MODULE_PARM_DESC(refuse_runs_buffer, "for tests: the next so many listings of a layer's runs find no room on the heap");

bool virtax_refuse_runs_buffer(void)
{
	uint left = READ_ONCE(refuse_runs_buffer);

	while (left) {
		uint was = cmpxchg(&refuse_runs_buffer, left, left - 1);

		if (was == left)
			return true;
		left = was;
	}
	return false;
}

#else

/* Built without the tests' hooks (VIRTAX_MODULE_TEST_HOOKS): the heap is always asked. */
bool virtax_refuse_runs_buffer(void)
{
	return false;
}

#endif

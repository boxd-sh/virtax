#include <linux/slab.h>
#include <linux/uaccess.h>

#include "virtax.h"

void *virtax_alloc(size_t size)
{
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

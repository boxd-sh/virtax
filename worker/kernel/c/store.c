#include <linux/highmem.h>
#include <linux/slab.h>
#include <linux/xarray.h>

#include "virtax.h"

void *virtax_store_new(void)
{
	struct xarray *store = kzalloc(sizeof(*store), GFP_KERNEL);

	if (store)
		xa_init(store);
	return store;
}

void virtax_store_free(struct xarray *store)
{
	unsigned long index;
	void *entry;

	xa_for_each(store, index, entry) {
		if (!xa_is_value(entry))
			put_page(entry);
		cond_resched();
	}
	xa_destroy(store);
	kfree(store);
}

struct page *virtax_store_get(struct xarray *store, u64 index)
{
	void *entry = xa_load(store, index);

	return xa_is_value(entry) ? NULL : entry;
}

bool virtax_store_absent(struct xarray *store, u64 index)
{
	return xa_is_value(xa_load(store, index));
}

struct page *virtax_store_offer(struct xarray *store, u64 index, struct page *page, int *failed)
{
	void *old = xa_cmpxchg(store, index, NULL, page, GFP_KERNEL);

	if (xa_is_err(old)) {
		*failed = xa_err(old);
		return NULL;
	}
	if (!old)
		return page;
	return xa_is_value(old) ? NULL : old;
}

void virtax_store_mark_absent(struct xarray *store, u64 index)
{
	xa_cmpxchg(store, index, NULL, xa_mk_value(0), GFP_KERNEL);
}

bool virtax_store_next(struct xarray *store, u64 *index)
{
	unsigned long found;
	void *entry;

	cond_resched();
	xa_for_each_start(store, found, entry, *index) {
		if (!xa_is_value(entry)) {
			*index = found;
			return true;
		}
	}
	return false;
}

int virtax_store_export(struct xarray *store, struct file *file)
{
	unsigned long index;
	void *entry;
	int error;

	error = vfs_truncate(&file->f_path, 0);
	if (error)
		return error;
	xa_for_each(store, index, entry) {
		loff_t position = (loff_t)index << PAGE_SHIFT;
		void *address;
		ssize_t written;

		if (xa_is_value(entry))
			continue;
		address = kmap_local_page(entry);
		written = kernel_write(file, address, PAGE_SIZE, &position);
		kunmap_local(address);
		if (written != PAGE_SIZE)
			return written < 0 ? written : -EIO;
		cond_resched();
	}
	return vfs_fsync(file, 0);
}

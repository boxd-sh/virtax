#include <linux/atomic.h>
#include <linux/highmem.h>
#include <linux/slab.h>
#include <linux/xarray.h>

#include "virtax.h"

static atomic64_t virtax_held = ATOMIC64_INIT(0);

u64 virtax_held_pages(void)
{
	return atomic64_read(&virtax_held);
}

static void virtax_gone(u64 pages)
{
	if (!pages)
		return;
	atomic64_sub(pages, &virtax_held);
	virtax_away_freed();
}

/* The zero page stands for a run written as zeros; it holds no memory of its own. */
static bool virtax_counted(void *entry)
{
	return entry && !xa_is_value(entry) && entry != virtax_zero_page();
}

static u64 virtax_slot_of(void *entry)
{
	return xa_is_value(entry) ? xa_to_value(entry) : 0;
}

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
	u64 pages = 0;
	void *entry;

	xa_for_each(store, index, entry) {
		u64 slot = virtax_slot_of(entry);

		if (!xa_is_value(entry)) {
			if (virtax_counted(entry))
				pages++;
			put_page(entry);
		} else if (slot) {
			virtax_away_free_slot(slot - 1);
		}
		cond_resched();
	}
	xa_destroy(store);
	kfree(store);
	virtax_gone(pages);
}

struct page *virtax_store_get(struct xarray *store, u64 index)
{
	void *entry = xa_load(store, index);

	return xa_is_value(entry) ? NULL : entry;
}

static struct page *virtax_store_get_held(struct xarray *store, u64 index, u64 *slot)
{
	struct page *page = NULL;
	void *entry;

	rcu_read_lock();
	for (;;) {
		entry = xa_load(store, index);
		*slot = virtax_slot_of(entry);
		if (!entry || xa_is_value(entry)) {
			page = NULL;
			break;
		}
		page = entry;
		if (get_page_unless_zero(page)) {
			if (xa_load(store, index) == entry)
				break;
			put_page(page);
		}
	}
	rcu_read_unlock();
	return page;
}

u64 virtax_store_slot(struct xarray *store, u64 index)
{
	return virtax_slot_of(xa_load(store, index));
}

bool virtax_store_absent(struct xarray *store, u64 index)
{
	void *entry = xa_load(store, index);

	return xa_is_value(entry) && xa_to_value(entry) == 0;
}

struct page *virtax_store_offer(struct xarray *store, u64 index, struct page *page, int *failed)
{
	void *old = xa_cmpxchg(store, index, NULL, page, GFP_KERNEL);

	if (xa_is_err(old)) {
		*failed = xa_err(old);
		return NULL;
	}
	if (!old) {
		if (virtax_counted(page))
			atomic64_inc(&virtax_held);
		return page;
	}
	return xa_is_value(old) ? NULL : old;
}

bool virtax_store_put_away(struct xarray *store, u64 index, struct page *page, u64 slot)
{
	void *old = xa_cmpxchg(store, index, page, xa_mk_value(slot + 1), GFP_KERNEL);

	if (old != page)
		return false;
	put_page(page);
	virtax_gone(virtax_counted(page));
	return true;
}

struct page *virtax_store_bring(struct xarray *store, u64 index, u64 slot, struct page *page, bool *brought)
{
	void *old = xa_cmpxchg(store, index, xa_mk_value(slot + 1), page, GFP_KERNEL);

	*brought = false;
	if (xa_is_err(old))
		return NULL;
	if (old == xa_mk_value(slot + 1)) {
		atomic64_inc(&virtax_held);
		*brought = true;
		return page;
	}
	return xa_is_value(old) ? NULL : old;
}

struct page *virtax_store_take(struct xarray *store, u64 index)
{
	void *entry = xa_erase(store, index);
	u64 slot = virtax_slot_of(entry);

	if (slot)
		virtax_away_free_slot(slot - 1);
	if (!entry || xa_is_value(entry))
		return NULL;
	virtax_gone(virtax_counted(entry));
	return entry;
}

bool virtax_store_drop(struct xarray *store, u64 index, struct page *page)
{
	void *old = xa_cmpxchg(store, index, page, NULL, GFP_KERNEL);

	if (old != page)
		return false;
	put_page(page);
	virtax_gone(virtax_counted(page));
	return true;
}

int virtax_store_set(struct xarray *store, u64 index, struct page *page)
{
	void *old;

	if (page == virtax_zero_page())
		get_page(page);
	old = xa_store(store, index, page, GFP_KERNEL);
	if (xa_is_err(old)) {
		if (page == virtax_zero_page())
			put_page(page);
		return xa_err(old);
	}
	if (virtax_counted(page))
		atomic64_inc(&virtax_held);
	if (old && !xa_is_value(old)) {
		bool counted = virtax_counted(old);

		put_page(old);
		virtax_gone(counted);
	} else if (virtax_slot_of(old)) {
		virtax_away_free_slot(virtax_slot_of(old) - 1);
	}
	return 0;
}

struct page *virtax_store_unzero(struct xarray *store, u64 index, struct page *page)
{
	void *old = xa_cmpxchg(store, index, virtax_zero_page(), page, GFP_KERNEL);

	if (old != virtax_zero_page())
		return xa_is_err(old) || xa_is_value(old) ? NULL : old;
	put_page(old);
	atomic64_inc(&virtax_held);
	return page;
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
		if (!xa_is_value(entry) || xa_to_value(entry)) {
			*index = found;
			return true;
		}
	}
	return false;
}

bool virtax_store_next_page(struct xarray *store, u64 *index)
{
	unsigned long found;
	void *entry;

	xa_for_each_start(store, found, entry, *index) {
		if (!xa_is_value(entry)) {
			*index = found;
			return true;
		}
	}
	return false;
}

struct page *virtax_store_read(struct xarray *store, u64 index, struct page *bounce)
{
	for (;;) {
		u64 slot;
		struct page *page = virtax_store_get_held(store, index, &slot);

		if (page) {
			copy_highpage(bounce, page);
			put_page(page);
			return bounce;
		}
		if (!slot)
			return NULL;
		if (virtax_away_read(slot - 1, bounce) < 0)
			return NULL;
		if (virtax_store_slot(store, index) == slot)
			return bounce;
	}
}

int virtax_store_export(struct xarray *store, struct file *file)
{
	struct page *bounce = alloc_page(GFP_KERNEL);
	unsigned long index;
	void *entry;
	int error;

	if (!bounce)
		return -ENOMEM;
	error = vfs_truncate(&file->f_path, 0);
	if (error)
		goto out;
	xa_for_each(store, index, entry) {
		loff_t position = (loff_t)index << PAGE_SHIFT;
		struct page *page;
		void *address;
		ssize_t written;

		if (xa_is_value(entry) && !xa_to_value(entry))
			continue;
		page = virtax_store_read(store, index, bounce);
		if (!page)
			continue;
		address = kmap_local_page(page);
		written = kernel_write(file, address, PAGE_SIZE, &position);
		kunmap_local(address);
		if (written != PAGE_SIZE) {
			error = written < 0 ? written : -EIO;
			goto out;
		}
		cond_resched();
	}
	error = vfs_fsync(file, 0);
out:
	__free_page(bounce);
	return error;
}

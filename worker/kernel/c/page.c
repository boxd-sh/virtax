#include <linux/highmem.h>

#include "virtax.h"

static struct page *virtax_zero;

struct page *virtax_page_new(void)
{
	return alloc_page(GFP_HIGHUSER | __GFP_ZERO);
}

/*
 * A page only if one is free at once: no reclaim, no wait, no warning. For
 * what is a favour (the pages a write takes with its run), which must never
 * take what the write itself needs.
 */
struct page *virtax_page_new_at_once(void)
{
	return alloc_page((GFP_HIGHUSER | __GFP_NOWARN) & ~__GFP_DIRECT_RECLAIM);
}

void virtax_page_copy(struct page *to, struct page *from)
{
	copy_highpage(to, from);
}

void virtax_page_put(struct page *page)
{
	put_page(page);
}

void virtax_page_get(struct page *page)
{
	get_page(page);
}

bool virtax_page_mapped(struct page *page)
{
	return folio_mapped(page_folio(page));
}

struct page *virtax_zero_page(void)
{
	return virtax_zero;
}

#if VIRTAX_CAN_INSERT
vm_fault_t virtax_insert(struct vm_fault *vmf, struct page *page, bool write)
{
	return vmf_insert_page_mkwrite(vmf, page, write);
}
#else
vm_fault_t virtax_insert(struct vm_fault *vmf, struct page *page, bool write)
{
	return VM_FAULT_SIGBUS;
}
#endif

int virtax_page_from_user(struct page *page, u64 from)
{
	void *address = kmap_local_page(page);
	unsigned long left = copy_from_user(address, (const void __user *)(uintptr_t)from, PAGE_SIZE);

	kunmap_local(address);
	return left ? -EFAULT : 0;
}

int virtax_page_to_user(u64 to, struct page *page)
{
	void *address = kmap_local_page(page);
	unsigned long left = copy_to_user((void __user *)(uintptr_t)to, address, PAGE_SIZE);

	kunmap_local(address);
	return left ? -EFAULT : 0;
}

bool virtax_page_is_zero(struct page *page)
{
	void *address = kmap_local_page(page);
	bool zero = *(const u64 *)address == 0 && !memchr_inv(address, 0, PAGE_SIZE);

	kunmap_local(address);
	return zero;
}

void virtax_resched(void)
{
	cond_resched();
}

#if VIRTAX_CAN_INSERT
/*
 * Maps `page` writable `offset` pages from the fault's address in the
 * fault's own mapping, as the fault itself would map it for a write: for the
 * pages a write copied up with its run, so that their next write (a vCPU's
 * through KVM's fast path) needs no fault of the module.
 */
bool virtax_insert_near_writable(struct vm_fault *vmf, long offset, struct page *page)
{
	struct vm_fault near = {
		.vma = vmf->vma,
		.address = vmf->address + offset * (long)PAGE_SIZE,
	};

	return vmf_insert_page_mkwrite(&near, page, true) == VM_FAULT_NOPAGE;
}
#else
bool virtax_insert_near_writable(struct vm_fault *vmf, long offset, struct page *page)
{
	return false;
}
#endif

bool virtax_insert_near(struct vm_fault *vmf, long offset, struct page *page)
{
	unsigned long address = vmf->address + offset * (long)PAGE_SIZE;

	return vm_insert_page(vmf->vma, address, page) == 0;
}

int virtax_pages_init(void)
{
	virtax_zero = virtax_page_new();
	return virtax_zero ? 0 : -ENOMEM;
}

void virtax_pages_exit(void)
{
	__free_page(virtax_zero);
}

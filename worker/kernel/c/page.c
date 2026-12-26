#include <linux/highmem.h>

#include "virtax.h"

static struct page *virtax_zero;

struct page *virtax_page_new(void)
{
	return alloc_page(GFP_HIGHUSER | __GFP_ZERO);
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

/*
 * Whether the kernel may hold the page pinned (FOLL_PIN): a reference count of GUP_PIN_COUNTING_BIAS or more, which
 * nothing but pins and a page mapped by over a thousand processes reach; one read of the count. The zero page, which
 * every store and mapping of a run written as zeros holds, is never pinned to be written: it is never mapped so.
 */
bool virtax_page_pinned(struct page *page)
{
	return page != virtax_zero && folio_maybe_dma_pinned(page_folio(page));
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

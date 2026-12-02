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

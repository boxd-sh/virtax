#include "virtax.h"

static vm_fault_t virtax_answer(int answer)
{
	if (answer >= 0)
		return answer;
	return answer == -ENOMEM ? VM_FAULT_OOM : VM_FAULT_SIGBUS;
}

static vm_fault_t virtax_memory_fault(struct vm_fault *vmf)
{
	return virtax_answer(virtax_fault(vmf->vma->vm_file->private_data, vmf->pgoff, vmf,
					  vmf->flags & FAULT_FLAG_WRITE, NULL));
}

static vm_fault_t virtax_memory_mkwrite(struct vm_fault *vmf)
{
	return virtax_answer(virtax_fault(vmf->vma->vm_file->private_data, vmf->pgoff, vmf, true, vmf->page));
}

const struct vm_operations_struct virtax_memory_vm_operations = {
	.fault = virtax_memory_fault,
	.page_mkwrite = virtax_memory_mkwrite,
};

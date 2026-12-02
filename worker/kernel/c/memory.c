#include <linux/uaccess.h>

#include "abi.h"
#include "virtax.h"

static long virtax_memory_release_pages(struct file *file, unsigned long argument)
{
	struct virtax_release release;

	if (copy_from_user(&release, (void __user *)argument, sizeof(release)))
		return -EFAULT;
	if (!file->private_data)
		return -EINVAL;
	release.released = virtax_release(file->private_data, release.first, release.count);
	return copy_to_user((void __user *)argument, &release, sizeof(release)) ? -EFAULT : 0;
}

static long virtax_memory_unlocked_ioctl(struct file *file, unsigned int command, unsigned long argument)
{
	struct virtax_take take;
	void *inode;
	void *memory;

	if (command == VIRTAX_MEMORY_RELEASE)
		return virtax_memory_release_pages(file, argument);
	if (command != VIRTAX_MEMORY_TAKE)
		return -ENOTTY;
	if (copy_from_user(&take, (void __user *)argument, sizeof(take)))
		return -EFAULT;
	if (file->private_data)
		return -EBUSY;
	memory = virtax_memory_take(take.memory, &take.size, &inode);
	if (memory) {
		if (cmpxchg(&file->private_data, NULL, memory)) {
			virtax_memory_give(memory);
			return -EBUSY;
		}
		file->f_mapping = ((struct inode *)inode)->i_mapping;
		take.failure = 0;
	} else {
		take.failure = VIRTAX_NO_SUCH_MEMORY;
	}
	return copy_to_user((void __user *)argument, &take, sizeof(take)) ? -EFAULT : 0;
}

static int virtax_memory_mmap(struct file *file, struct vm_area_struct *vma)
{
	if (!file->private_data || !(vma->vm_flags & VM_SHARED))
		return -EINVAL;
	vm_flags_set(vma, VM_DONTEXPAND | VM_MIXEDMAP);
	vma->vm_ops = &virtax_memory_vm_operations;
	return 0;
}

static int virtax_memory_open(struct inode *inode, struct file *file)
{
	file->private_data = NULL;
	return 0;
}

static int virtax_memory_release(struct inode *inode, struct file *file)
{
	if (file->private_data)
		virtax_memory_give(file->private_data);
	return 0;
}

static const struct file_operations virtax_memory_operations = {
	.owner = THIS_MODULE,
	.open = virtax_memory_open,
	.release = virtax_memory_release,
	.unlocked_ioctl = virtax_memory_unlocked_ioctl,
	.mmap = virtax_memory_mmap,
};

struct miscdevice virtax_memory_device = {
	.minor = MISC_DYNAMIC_MINOR,
	.name = "virtax-memory",
	.fops = &virtax_memory_operations,
	.mode = 0600,
};

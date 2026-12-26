#include <linux/mutex.h>
#include <linux/slab.h>
#include <linux/uaccess.h>

#include "abi.h"
#include "virtax.h"

static DEFINE_MUTEX(virtax_taking);

/*
 * What a file of the memory device has taken: the memory, and whether the
 * take is still open, so that write() may lay into its regions.
 */
struct virtax_taken {
	void *memory;
	bool open;
};

void *virtax_taken_memory(struct file *file)
{
	struct virtax_taken *taken = smp_load_acquire(&file->private_data);

	return taken ? taken->memory : NULL;
}

static long virtax_memory_release_pages(struct file *file, unsigned long argument)
{
	struct virtax_release release;

	if (copy_from_user(&release, (void __user *)argument, sizeof(release)))
		return -EFAULT;
	if (!virtax_taken_memory(file))
		return -EINVAL;
	if (release.first + release.count < release.first)
		return -EINVAL;
	release.released = virtax_release(virtax_taken_memory(file), release.first, release.count);
	return copy_to_user((void __user *)argument, &release, sizeof(release)) ? -EFAULT : 0;
}

/*
 * Seals an open take: from then on write() refuses the memory's regions.
 * Returns once no write() into them is in flight, so that a vmm that runs
 * the machine after this never sees a page replaced under it: 0 when this
 * call sealed it, 1 when the take was sealed already (a plain take, or one
 * sealed before).
 */
static long virtax_memory_seal(struct file *file)
{
	struct virtax_taken *taken;
	bool already;

	mutex_lock(&virtax_taking);
	taken = file->private_data;
	if (!taken) {
		mutex_unlock(&virtax_taking);
		return -EINVAL;
	}
	already = !taken->open;
	if (taken->open) {
		virtax_memory_sealed(taken->memory);
		taken->open = false;
	}
	mutex_unlock(&virtax_taking);
	virtax_memory_laid(taken->memory);
	return already ? 1 : 0;
}

static long virtax_memory_unlocked_ioctl(struct file *file, unsigned int command, unsigned long argument)
{
	struct virtax_taken *taken;
	struct virtax_take take;
	void *inode;
	void *memory;

	if (command == VIRTAX_MEMORY_RELEASE)
		return virtax_memory_release_pages(file, argument);
	if (command == VIRTAX_MEMORY_SEAL)
		return virtax_memory_seal(file);
	if (command != VIRTAX_MEMORY_TAKE)
		return -ENOTTY;
	if (copy_from_user(&take, (void __user *)argument, sizeof(take)))
		return -EFAULT;
	if (take.mode & ~VIRTAX_TAKE_OPEN)
		return -EINVAL;
	if (READ_ONCE(file->private_data))
		return -EBUSY;
	taken = kmalloc(sizeof(*taken), GFP_KERNEL);
	if (!taken)
		return -ENOMEM;
	taken->open = take.mode & VIRTAX_TAKE_OPEN;
	memory = virtax_memory_take(take.memory, &take.size, &inode, taken->open);
	taken->memory = memory;
	if (memory) {
		/*
		 * The file's mapping is the memory's before the file says it is
		 * taken: mmap reads private_data with acquire and then links the
		 * VMA to f_mapping, so a mapping made at once is always the
		 * memory's, which written, freeze, release and eviction reach.
		 */
		mutex_lock(&virtax_taking);
		if (file->private_data) {
			mutex_unlock(&virtax_taking);
			virtax_memory_give(memory, taken->open);
			kfree(taken);
			return -EBUSY;
		}
		file->f_mapping = ((struct inode *)inode)->i_mapping;
		smp_store_release(&file->private_data, taken);
		mutex_unlock(&virtax_taking);
		take.failure = 0;
	} else {
		kfree(taken);
		take.failure = VIRTAX_NO_SUCH_MEMORY;
	}
	return copy_to_user((void __user *)argument, &take, sizeof(take)) ? -EFAULT : 0;
}

static int virtax_memory_mmap(struct file *file, struct vm_area_struct *vma)
{
	if (!virtax_taken_memory(file) || !(vma->vm_flags & VM_SHARED))
		return -EINVAL;
	/*
	 * VM_MIXEDMAP lets a fault map a run's neighbours with vm_insert_page;
	 * it also has fork() copy every PTE of the mapping into the child,
	 * under the parent's mmap lock held for writing (12 ms a GiB mapped).
	 * A child (a vmm or a helper the worker starts) never uses its parent's
	 * mapping of a machine's memory: VM_DONTCOPY leaves it out of the child.
	 */
	vm_flags_set(vma, VM_DONTEXPAND | VM_MIXEDMAP | VM_DONTCOPY);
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
	struct virtax_taken *taken = file->private_data;

	if (taken) {
		virtax_memory_give(taken->memory, taken->open);
		kfree(taken);
	}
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

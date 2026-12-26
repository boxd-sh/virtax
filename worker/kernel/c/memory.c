#include <linux/list.h>
#include <linux/mutex.h>
#include <linux/sched/mm.h>
#include <linux/slab.h>
#include <linux/spinlock.h>
#include <linux/uaccess.h>

#include "abi.h"
#include "virtax.h"

static DEFINE_MUTEX(virtax_taking);

/*
 * A process that has mapped a taken file to be written, held (mmgrab) so that what the kernel marks it with stays
 * readable.
 */
struct virtax_mapper {
	struct virtax_mapper *next;
	struct mm_struct *mm;
};

/*
 * What a file of the memory device has taken: the memory, and whether the
 * take is still open, so that write() may lay into its regions; the
 * memory's inode, and every process that has mapped the file to be
 * written, until the
 * file is released (a mapping holds the file, so not before its last
 * mapping is gone). A file once mapped is in virtax_mapped.
 */
struct virtax_taken {
	void *memory;
	bool open;
	void *inode;
	struct virtax_mapper *mappers;
	struct list_head link;
};

/*
 * Guards every taken file's mappers and virtax_mapped. Its own lock: a
 * freeze looks at them under the module's lock, and virtax_taking is held
 * while a memory is given back, which takes the module's lock.
 */
static DEFINE_SPINLOCK(virtax_mapping);
static LIST_HEAD(virtax_mapped);

static bool virtax_mm_has_pinned(const struct mm_struct *mm)
{
#if VIRTAX_HAS_MM_FLAGS
	return mm_flags_test(MMF_HAS_PINNED, mm);
#else
	return test_bit(MMF_HAS_PINNED, &mm->flags);
#endif
}

/*
 * Whether a process that has mapped the memory whose inode this is to be written has pinned pages (FOLL_PIN) at some
 * time: the kernel marks a process so at its first pin and never unmarks it, and a pin to write a page of the memory
 * is taken through a writable mapping of it, by the process that mapped it.
 */
bool virtax_memory_pinning(struct inode *inode)
{
	struct virtax_taken *taken;
	struct virtax_mapper *mapper;
	bool pinning = false;

	spin_lock(&virtax_mapping);
	list_for_each_entry(taken, &virtax_mapped, link) {
		if (taken->inode != inode)
			continue;
		for (mapper = taken->mappers; mapper && !pinning; mapper = mapper->next)
			pinning = virtax_mm_has_pinned(mapper->mm);
		if (pinning)
			break;
	}
	spin_unlock(&virtax_mapping);
	return pinning;
}

/* Counts the process mapping the file among its mappers, once. */
static int virtax_taken_mapped(struct virtax_taken *taken, struct mm_struct *mm)
{
	struct virtax_mapper *mapper = kmalloc(sizeof(*mapper), GFP_KERNEL);
	struct virtax_mapper *at;

	if (!mapper)
		return -ENOMEM;
	spin_lock(&virtax_mapping);
	for (at = taken->mappers; at; at = at->next)
		if (at->mm == mm)
			break;
	if (!at) {
		mmgrab(mm);
		mapper->mm = mm;
		mapper->next = taken->mappers;
		taken->mappers = mapper;
		mapper = NULL;
		if (list_empty(&taken->link))
			list_add(&taken->link, &virtax_mapped);
	}
	spin_unlock(&virtax_mapping);
	kfree(mapper);
	return 0;
}

/*
 * A mapping of a taken file made writable by mprotect: its process is counted among the file's mappers from then
 * on, as a writable mapping's is from its mmap. A pin to be written is taken only through a writable mapping, so a
 * process that maps the memory to read it alone (the worker, which reads a machine's memory to save or move it) is
 * never one, whatever it pins of its own.
 */
int virtax_memory_writable(struct file *file, struct mm_struct *mm)
{
	struct virtax_taken *taken = smp_load_acquire(&file->private_data);

	return taken ? virtax_taken_mapped(taken, mm) : 0;
}

/* Lets go of the processes that mapped the file, as it is released. */
static void virtax_taken_unmapped(struct virtax_taken *taken)
{
	struct virtax_mapper *mapper;

	spin_lock(&virtax_mapping);
	list_del_init(&taken->link);
	mapper = taken->mappers;
	taken->mappers = NULL;
	spin_unlock(&virtax_mapping);
	while (mapper) {
		struct virtax_mapper *next = mapper->next;

		mmdrop(mapper->mm);
		kfree(mapper);
		mapper = next;
	}
}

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
	taken = kzalloc(sizeof(*taken), GFP_KERNEL);
	if (!taken)
		return -ENOMEM;
	INIT_LIST_HEAD(&taken->link);
	taken->open = take.mode & VIRTAX_TAKE_OPEN;
	memory = virtax_memory_take(take.memory, &take.size, &inode, taken->open);
	taken->memory = memory;
	taken->inode = inode;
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
	struct virtax_taken *taken = smp_load_acquire(&file->private_data);
	int error;

	if (!taken || !taken->memory || !(vma->vm_flags & VM_SHARED))
		return -EINVAL;
	if (vma->vm_flags & VM_WRITE) {
		error = virtax_taken_mapped(taken, vma->vm_mm);
		if (error)
			return error;
	}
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
		virtax_taken_unmapped(taken);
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

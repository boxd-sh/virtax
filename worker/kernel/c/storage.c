#include <linux/highmem.h>
#include <linux/rwsem.h>
#include <linux/slab.h>
#include <linux/uaccess.h>

#include "abi.h"
#include "virtax.h"

struct virtax_handle {
	void *layer;
	bool incoming;
	bool finished;
	struct rw_semaphore finishing;
};

static int virtax_storage_device_open(struct inode *inode, struct file *file)
{
	file->private_data = NULL;
	return 0;
}

static int virtax_storage_release(struct inode *inode, struct file *file)
{
	struct virtax_handle *handle = file->private_data;

	if (handle) {
		virtax_storage_close(handle->layer, handle->incoming);
		kfree(handle);
	}
	return 0;
}

static long virtax_storage_bind(struct file *file, unsigned long argument, bool incoming)
{
	struct virtax_handle *handle;
	struct virtax_open open;
	void *layer;
	u64 size;
	int answer;

	if (copy_from_user(&open, (void __user *)argument, sizeof(open)))
		return -EFAULT;
	if (READ_ONCE(file->private_data))
		return -EBUSY;
	handle = kzalloc(sizeof(*handle), GFP_KERNEL);
	if (!handle)
		return -ENOMEM;
	answer = virtax_storage_open(open.layer, incoming, &layer, &size);
	if (answer < 0) {
		kfree(handle);
		return answer;
	}
	if (answer > 0) {
		kfree(handle);
		open.failure = answer;
		return copy_to_user((void __user *)argument, &open, sizeof(open)) ? -EFAULT : 0;
	}
	handle->layer = layer;
	handle->incoming = incoming;
	init_rwsem(&handle->finishing);
	if (cmpxchg(&file->private_data, NULL, handle)) {
		virtax_storage_close(layer, incoming);
		kfree(handle);
		return -EBUSY;
	}
	open.size = size;
	open.failure = 0;
	return copy_to_user((void __user *)argument, &open, sizeof(open)) ? -EFAULT : 0;
}

static long virtax_storage_unlocked_ioctl(struct file *file, unsigned int command, unsigned long argument)
{
	struct virtax_handle *handle = READ_ONCE(file->private_data);
	struct virtax_runs runs;
	long answer;

	switch (command) {
	case VIRTAX_STORAGE_OUTGOING:
		return virtax_storage_bind(file, argument, false);
	case VIRTAX_STORAGE_INCOMING:
		return virtax_storage_bind(file, argument, true);
	case VIRTAX_STORAGE_PAGES:
		if (!handle || handle->incoming)
			return -EINVAL;
		if (copy_from_user(&runs, (void __user *)argument, sizeof(runs)))
			return -EFAULT;
		answer = virtax_storage_runs(handle->layer, runs.runs, runs.capacity, &runs.count);
		if ((answer == 0 || answer == -ENOSPC) &&
		    copy_to_user((void __user *)argument, &runs, sizeof(runs)))
			return -EFAULT;
		return answer;
	case VIRTAX_STORAGE_FINISH:
		if (!handle || !handle->incoming)
			return -EINVAL;
		down_write(&handle->finishing);
		handle->finished = true;
		virtax_storage_finish(handle->layer);
		up_write(&handle->finishing);
		return 0;
	default:
		return -ENOTTY;
	}
}

static ssize_t virtax_storage_read(struct file *file, char __user *to, size_t count, loff_t *position)
{
	struct virtax_handle *handle = READ_ONCE(file->private_data);
	struct page *bounce;
	size_t done = 0;
	ssize_t failed = 0;

	if (!handle || handle->incoming || *position < 0)
		return -EINVAL;
	bounce = alloc_page(GFP_KERNEL);
	if (!bounce)
		return -ENOMEM;
	while (done < count) {
		u64 at = *position + done;
		size_t offset = at & (PAGE_SIZE - 1);
		size_t length = min_t(size_t, PAGE_SIZE - offset, count - done);
		struct page *page = virtax_storage_page(handle->layer, at >> PAGE_SHIFT, bounce);
		void *address;
		unsigned long left;

		if (!page) {
			failed = -ENODATA;
			break;
		}
		address = kmap_local_page(page);
		left = copy_to_user(to + done, address + offset, length);
		kunmap_local(address);
		if (left) {
			failed = -EFAULT;
			break;
		}
		done += length;
		cond_resched();
	}
	__free_page(bounce);
	*position += done;
	return done ? done : failed;
}

static ssize_t virtax_storage_write(struct file *file, const char __user *from, size_t count, loff_t *position)
{
	struct virtax_handle *handle = READ_ONCE(file->private_data);
	size_t done = 0;
	ssize_t failed = 0;

	if (!handle || !handle->incoming || *position < 0)
		return -EINVAL;
	down_read(&handle->finishing);
	if (handle->finished) {
		up_read(&handle->finishing);
		return -EPERM;
	}
	while (done < count) {
		u64 at = *position + done;
		size_t offset = at & (PAGE_SIZE - 1);
		size_t length = min_t(size_t, PAGE_SIZE - offset, count - done);
		struct page *page;
		void *address;
		unsigned long left;
		int filled = virtax_storage_fill(handle->layer, at >> PAGE_SHIFT, &page);

		if (filled) {
			failed = filled == -ENOSPC ? -EFBIG : filled;
			break;
		}
		address = kmap_local_page(page);
		left = copy_from_user(address + offset, from + done, length);
		kunmap_local(address);
		if (left) {
			failed = -EFAULT;
			break;
		}
		done += length;
		cond_resched();
	}
	up_read(&handle->finishing);
	*position += done;
	return done ? done : failed;
}

static const struct file_operations virtax_storage_operations = {
	.owner = THIS_MODULE,
	.open = virtax_storage_device_open,
	.release = virtax_storage_release,
	.unlocked_ioctl = virtax_storage_unlocked_ioctl,
	.read = virtax_storage_read,
	.write = virtax_storage_write,
};

struct miscdevice virtax_storage_device = {
	.minor = MISC_DYNAMIC_MINOR,
	.name = "virtax-storage",
	.fops = &virtax_storage_operations,
	.mode = 0600,
};

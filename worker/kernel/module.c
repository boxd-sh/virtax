#include <linux/anon_inodes.h>
#include <linux/fs.h>
#include <linux/fs_context.h>
#include <linux/highmem.h>
#include <linux/init.h>
#include <linux/miscdevice.h>
#include <linux/mm.h>
#include <linux/module.h>
#include <linux/mount.h>
#include <linux/mutex.h>
#include <linux/pagemap.h>
#include <linux/pseudo_fs.h>
#include <linux/slab.h>
#include <linux/uaccess.h>
#include <linux/xarray.h>

#define VIRTAX_NAME_SIZE 64
#define VIRTAX_NO_SUCH_MEMORY 5
#define VIRTAX_MAGIC 0x76697274

struct virtax_take {
	char memory[VIRTAX_NAME_SIZE];
	u64 size;
	u32 failure;
	u32 reserved;
};

#define VIRTAX_TAKE _IOWR('x', 1, struct virtax_take)

int virtax_host_ready(void);
int virtax_control_ioctl(unsigned int command, void *argument);
void *virtax_memory_take(const char *name, u64 *size, void **inode);
struct page *virtax_page_for(void *memory, u64 offset, bool write);
int virtax_page_write(void *memory, u64 offset, struct page *current_page);
void virtax_host_forget(void);

static DEFINE_MUTEX(virtax_mutex);
static struct page *virtax_zero;
static struct vfsmount *virtax_mount;

void *virtax_alloc(size_t size)
{
	return kvzalloc(size, GFP_KERNEL);
}

void virtax_free(void *pointer)
{
	kvfree(pointer);
}

void virtax_lock(void)
{
	mutex_lock(&virtax_mutex);
}

void virtax_unlock(void)
{
	mutex_unlock(&virtax_mutex);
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
	void *entry;

	xa_for_each(store, index, entry) {
		if (!xa_is_value(entry))
			put_page(entry);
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

int virtax_store_put(struct xarray *store, u64 index, struct page *page)
{
	return xa_err(xa_store(store, index, page, GFP_KERNEL));
}

int virtax_store_mark_absent(struct xarray *store, u64 index)
{
	return xa_err(xa_store(store, index, xa_mk_value(0), GFP_KERNEL));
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
	}
	return vfs_fsync(file, 0);
}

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

struct page *virtax_zero_page(void)
{
	return virtax_zero;
}

struct file *virtax_file_open(const char *path, bool write, u64 *size)
{
	struct file *file = filp_open(path, write ? O_RDWR | O_CREAT | O_LARGEFILE : O_RDONLY | O_LARGEFILE, 0600);

	if (IS_ERR(file))
		return NULL;
	*size = i_size_read(file_inode(file));
	return file;
}

void virtax_file_close(struct file *file)
{
	filp_close(file, NULL);
}

int virtax_file_page(struct file *file, u64 index, struct page *page)
{
	loff_t position = (loff_t)index << PAGE_SHIFT;
	loff_t data = vfs_llseek(file, position, SEEK_DATA);
	void *address;
	ssize_t read;

	if (data == -ENXIO || (data >= 0 && data >= position + PAGE_SIZE))
		return 0;
	address = kmap_local_page(page);
	read = kernel_read(file, address, PAGE_SIZE, &position);
	kunmap_local(address);
	return read < 0 ? read : 1;
}

void *virtax_inode_new(void)
{
	struct inode *inode = alloc_anon_inode(virtax_mount->mnt_sb);

	return IS_ERR(inode) ? NULL : inode;
}

void virtax_inode_free(struct inode *inode)
{
	iput(inode);
}

void virtax_zap(struct inode *inode, u64 first, u64 count)
{
	unmap_mapping_range(inode->i_mapping, (loff_t)first << PAGE_SHIFT, (loff_t)count << PAGE_SHIFT, 1);
}

int virtax_copy_to_user(u64 to, const void *from, size_t size)
{
	return copy_to_user((void __user *)(uintptr_t)to, from, size) ? -EFAULT : 0;
}

static vm_fault_t virtax_fault(struct vm_fault *vmf)
{
	struct page *page = virtax_page_for(vmf->vma->vm_file->private_data, vmf->pgoff,
					    vmf->flags & FAULT_FLAG_WRITE);

	if (!page)
		return VM_FAULT_SIGBUS;
	vmf->page = page;
	return 0;
}

static vm_fault_t virtax_page_mkwrite(struct vm_fault *vmf)
{
	struct file *file = vmf->vma->vm_file;
	int result = virtax_page_write(file->private_data, vmf->pgoff, vmf->page);

	if (result < 0)
		return result == -ENOMEM ? VM_FAULT_OOM : VM_FAULT_SIGBUS;
	if (result > 0) {
		unmap_mapping_range(file->f_mapping, (loff_t)vmf->pgoff << PAGE_SHIFT, PAGE_SIZE, 1);
		return VM_FAULT_NOPAGE;
	}
	lock_page(vmf->page);
	return VM_FAULT_LOCKED;
}

static const struct vm_operations_struct virtax_memory_vm_operations = {
	.fault = virtax_fault,
	.page_mkwrite = virtax_page_mkwrite,
};

static long virtax_control_unlocked_ioctl(struct file *file, unsigned int command, unsigned long argument)
{
	size_t size = _IOC_SIZE(command);
	void *buffer;
	long result;

	if (_IOC_TYPE(command) != 'x' || _IOC_DIR(command) != (_IOC_READ | _IOC_WRITE))
		return -ENOTTY;
	buffer = kvmalloc(size, GFP_KERNEL);
	if (!buffer)
		return -ENOMEM;
	if (copy_from_user(buffer, (void __user *)argument, size)) {
		result = -EFAULT;
		goto out;
	}
	result = virtax_control_ioctl(command, buffer);
	if (result == 0 && copy_to_user((void __user *)argument, buffer, size))
		result = -EFAULT;
out:
	kvfree(buffer);
	return result;
}

static long virtax_memory_unlocked_ioctl(struct file *file, unsigned int command, unsigned long argument)
{
	struct virtax_take take;
	void *inode;
	void *memory;

	if (command != VIRTAX_TAKE)
		return -ENOTTY;
	if (copy_from_user(&take, (void __user *)argument, sizeof(take)))
		return -EFAULT;
	if (file->private_data)
		return -EBUSY;
	memory = virtax_memory_take(take.memory, &take.size, &inode);
	if (memory) {
		file->private_data = memory;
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
	vm_flags_set(vma, VM_DONTEXPAND);
	vma->vm_ops = &virtax_memory_vm_operations;
	return 0;
}

static const struct file_operations virtax_control_operations = {
	.owner = THIS_MODULE,
	.unlocked_ioctl = virtax_control_unlocked_ioctl,
};

static int virtax_memory_open(struct inode *inode, struct file *file)
{
	file->private_data = NULL;
	return 0;
}

static const struct file_operations virtax_memory_operations = {
	.owner = THIS_MODULE,
	.open = virtax_memory_open,
	.unlocked_ioctl = virtax_memory_unlocked_ioctl,
	.mmap = virtax_memory_mmap,
};

static struct miscdevice virtax_control_device = {
	.minor = MISC_DYNAMIC_MINOR,
	.name = "virtax-control",
	.fops = &virtax_control_operations,
	.mode = 0600,
};

static struct miscdevice virtax_memory_device = {
	.minor = MISC_DYNAMIC_MINOR,
	.name = "virtax-memory",
	.fops = &virtax_memory_operations,
	.mode = 0600,
};

static int virtax_init_fs_context(struct fs_context *context)
{
	return init_pseudo(context, VIRTAX_MAGIC) ? 0 : -ENOMEM;
}

static struct file_system_type virtax_fs = {
	.name = "virtax",
	.init_fs_context = virtax_init_fs_context,
	.kill_sb = kill_anon_super,
};

static int __init virtax_host_init(void)
{
	int error;

	if (!virtax_host_ready())
		return -ENODEV;
	virtax_zero = alloc_page(GFP_HIGHUSER | __GFP_ZERO);
	if (!virtax_zero)
		return -ENOMEM;
	virtax_mount = kern_mount(&virtax_fs);
	if (IS_ERR(virtax_mount)) {
		error = PTR_ERR(virtax_mount);
		goto zero;
	}
	error = misc_register(&virtax_control_device);
	if (error)
		goto mount;
	error = misc_register(&virtax_memory_device);
	if (error)
		goto control;
	return 0;
control:
	misc_deregister(&virtax_control_device);
mount:
	kern_unmount(virtax_mount);
zero:
	__free_page(virtax_zero);
	return error;
}

static void __exit virtax_host_exit(void)
{
	misc_deregister(&virtax_memory_device);
	misc_deregister(&virtax_control_device);
	virtax_host_forget();
	kern_unmount(virtax_mount);
	__free_page(virtax_zero);
}

module_init(virtax_host_init);
module_exit(virtax_host_exit);
MODULE_LICENSE("GPL");
MODULE_DESCRIPTION("virtax: the memory of the machines on a worker, in layers");

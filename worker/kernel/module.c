#include <linux/fs.h>
#include <linux/init.h>
#include <linux/miscdevice.h>
#include <linux/mm.h>
#include <linux/module.h>
#include <linux/slab.h>
#include <linux/uaccess.h>

int virtax_host_ready(void);
int virtax_control_ioctl(unsigned int command, void *argument);
int virtax_memory_ioctl(unsigned int command, void *argument);

static long virtax_ioctl(unsigned int command, unsigned long argument,
			 int (*handle)(unsigned int, void *))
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
	result = handle(command, buffer);
	if (result == 0 && copy_to_user((void __user *)argument, buffer, size))
		result = -EFAULT;
out:
	kvfree(buffer);
	return result;
}

static long virtax_control_unlocked_ioctl(struct file *file, unsigned int command,
					  unsigned long argument)
{
	return virtax_ioctl(command, argument, virtax_control_ioctl);
}

static long virtax_memory_unlocked_ioctl(struct file *file, unsigned int command,
					 unsigned long argument)
{
	return virtax_ioctl(command, argument, virtax_memory_ioctl);
}

static const struct file_operations virtax_control_operations = {
	.owner = THIS_MODULE,
	.unlocked_ioctl = virtax_control_unlocked_ioctl,
};

static const struct file_operations virtax_memory_operations = {
	.owner = THIS_MODULE,
	.unlocked_ioctl = virtax_memory_unlocked_ioctl,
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

static int __init virtax_host_init(void)
{
	int error;

	if (!virtax_host_ready())
		return -ENODEV;
	error = misc_register(&virtax_control_device);
	if (error)
		return error;
	error = misc_register(&virtax_memory_device);
	if (error)
		misc_deregister(&virtax_control_device);
	return error;
}

static void __exit virtax_host_exit(void)
{
	misc_deregister(&virtax_memory_device);
	misc_deregister(&virtax_control_device);
}

module_init(virtax_host_init);
module_exit(virtax_host_exit);
MODULE_LICENSE("GPL");

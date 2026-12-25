#include <linux/delay.h>
#include <linux/moduleparam.h>
#include <linux/slab.h>
#include <linux/uaccess.h>

#include "abi.h"
#include "virtax.h"

#ifdef VIRTAX_TEST_HOOKS
/*
 * For the module's tests: set to 1, the next write() waits once it has let
 * the module's lock go, before it lays anything, until it is set to 0 again;
 * it reads 2 while that write waits.
 */
static uint hold_write;
module_param(hold_write, uint, 0600);
MODULE_PARM_DESC(hold_write, "for tests: 1 holds the next write() before it lays anything, reading 2 while held, until set to 0");

void virtax_hold_write(void)
{
	if (cmpxchg(&hold_write, 1, 2) != 1)
		return;
	while (READ_ONCE(hold_write))
		msleep(1);
}

#else

/* Built without the tests' hooks (VIRTAX_MODULE_TEST_HOOKS): no write() is held. */
void virtax_hold_write(void)
{
}

#endif

static long virtax_control_unlocked_ioctl(struct file *file, unsigned int command, unsigned long argument)
{
	size_t size = _IOC_SIZE(command);
	void *buffer;
	long result;

	if (_IOC_TYPE(command) != VIRTAX_KIND || _IOC_DIR(command) != (_IOC_READ | _IOC_WRITE))
		return -ENOTTY;
	buffer = kvmalloc(size, GFP_KERNEL);
	if (!buffer)
		return -ENOMEM;
	if (copy_from_user(buffer, (void __user *)argument, size)) {
		result = -EFAULT;
		goto out;
	}
	result = virtax_control_ioctl(command, buffer);
	if ((result == 0 || result == -ENOSPC) && copy_to_user((void __user *)argument, buffer, size))
		result = -EFAULT;
out:
	kvfree(buffer);
	return result;
}

static const struct file_operations virtax_control_operations = {
	.owner = THIS_MODULE,
	.unlocked_ioctl = virtax_control_unlocked_ioctl,
};

struct miscdevice virtax_control_device = {
	.minor = MISC_DYNAMIC_MINOR,
	.name = "virtax-control",
	.fops = &virtax_control_operations,
	.mode = 0600,
};

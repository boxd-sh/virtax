#include <linux/init.h>
#include <linux/module.h>

int virtax_guest_ready(void);

static int __init virtax_guest_init(void)
{
	return virtax_guest_ready() ? 0 : -ENODEV;
}

static void __exit virtax_guest_exit(void)
{
}

module_init(virtax_guest_init);
module_exit(virtax_guest_exit);
MODULE_LICENSE("GPL");

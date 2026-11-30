#include <linux/init.h>
#include <linux/module.h>

int virtax_host_ready(void);

static int __init virtax_host_init(void)
{
	return virtax_host_ready() ? 0 : -ENODEV;
}

static void __exit virtax_host_exit(void)
{
}

module_init(virtax_host_init);
module_exit(virtax_host_exit);
MODULE_LICENSE("GPL");

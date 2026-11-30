#include <linux/init.h>
#include <linux/module.h>

#include "virtax.h"

static int __init virtax_host_init(void)
{
	int error;

	if (!VIRTAX_CAN_INSERT) {
		pr_err("virtax_host: this kernel cannot install a page in a fault with vmf_insert_page_mkwrite; it needs 6.17 or later\n");
		return -ENODEV;
	}
	if (!virtax_host_ready())
		return -ENODEV;
	error = virtax_pages_init();
	if (error)
		return error;
	error = virtax_inodes_init();
	if (error)
		goto pages;
	error = misc_register(&virtax_control_device);
	if (error)
		goto inodes;
	error = misc_register(&virtax_memory_device);
	if (error)
		goto control;
	error = misc_register(&virtax_storage_device);
	if (error)
		goto memory;
	return 0;
memory:
	misc_deregister(&virtax_memory_device);
control:
	misc_deregister(&virtax_control_device);
inodes:
	virtax_inodes_exit();
pages:
	virtax_pages_exit();
	return error;
}

static void __exit virtax_host_exit(void)
{
	misc_deregister(&virtax_storage_device);
	misc_deregister(&virtax_memory_device);
	misc_deregister(&virtax_control_device);
	virtax_host_forget();
	virtax_inodes_exit();
	virtax_pages_exit();
}

module_init(virtax_host_init);
module_exit(virtax_host_exit);
MODULE_LICENSE("GPL");
MODULE_DESCRIPTION("virtax: the memory of the machines on a worker, in layers");

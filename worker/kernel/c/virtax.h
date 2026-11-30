#ifndef VIRTAX_H
#define VIRTAX_H

#include <linux/fs.h>
#include <linux/miscdevice.h>
#include <linux/module.h>
#include <linux/mm.h>
#include <linux/types.h>
#include <linux/version.h>

#define VIRTAX_CAN_INSERT (LINUX_VERSION_CODE >= KERNEL_VERSION(6, 17, 0))

int virtax_host_ready(void);
int virtax_control_ioctl(unsigned int command, void *argument);
void *virtax_memory_take(const char *name, u64 *size, void **inode);
void virtax_memory_give(void *memory);
int virtax_fault(void *memory, u64 offset, struct vm_fault *vmf, bool write, struct page *current_page);
int virtax_storage_open(const char *name, bool incoming, void **layer, u64 *size);
void virtax_storage_close(void *layer, bool incoming);
int virtax_storage_runs(void *layer, u64 to, u64 capacity, u64 *count);
struct page *virtax_storage_page(void *layer, u64 index, struct page *bounce);
int virtax_storage_fill(void *layer, u64 index, struct page **page);
void virtax_storage_finish(void *layer);
void virtax_host_forget(void);

int virtax_pages_init(void);
void virtax_pages_exit(void);
int virtax_inodes_init(void);
void virtax_inodes_exit(void);

extern const struct vm_operations_struct virtax_memory_vm_operations;
extern struct miscdevice virtax_control_device;
extern struct miscdevice virtax_memory_device;
extern struct miscdevice virtax_storage_device;

#endif

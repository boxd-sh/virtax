#include <linux/anon_inodes.h>
#include <linux/fs_context.h>
#include <linux/mount.h>
#include <linux/pseudo_fs.h>

#include <linux/mm.h>
#include <linux/pagemap.h>

#include "virtax.h"

#define VIRTAX_MAGIC 0x76697274

static struct vfsmount *virtax_mount;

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

void virtax_protect(struct inode *inode, u64 first, u64 count)
{
	wp_shared_mapping_range(inode->i_mapping, first, count);
}

static int virtax_init_fs_context(struct fs_context *context)
{
	return init_pseudo(context, VIRTAX_MAGIC) ? 0 : -ENOMEM;
}

static struct file_system_type virtax_fs = {
	.name = "virtax",
	.init_fs_context = virtax_init_fs_context,
	.kill_sb = kill_anon_super,
};

int virtax_inodes_init(void)
{
	virtax_mount = kern_mount(&virtax_fs);
	return IS_ERR(virtax_mount) ? PTR_ERR(virtax_mount) : 0;
}

void virtax_inodes_exit(void)
{
	kern_unmount(virtax_mount);
}

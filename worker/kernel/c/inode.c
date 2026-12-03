#include <linux/anon_inodes.h>
#include <linux/fs_context.h>
#include <linux/mount.h>
#include <linux/pseudo_fs.h>

#include <linux/mm.h>
#include <linux/pagemap.h>
#include <linux/slab.h>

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

/* Pages one call of clean_record_shared_mapping_range covers: its bitmap's bits. */
#define VIRTAX_CLEANED_AT_ONCE (PAGE_SIZE * BITS_PER_BYTE)

/*
 * Write-protects the pages and clears their PTEs' dirty bits, so that the
 * next write to any of them faults through page_mkwrite and is marked: a PTE
 * left read only but dirty is made writable again without page_mkwrite, by an
 * mprotect back to writable or a NUMA hinting fault, since the VMA has
 * page_mkwrite (can_change_shared_pte_writable). Without memory for the
 * bitmap that cleaning records into, the pages are unmapped instead.
 */
void virtax_protect(struct inode *inode, u64 first, u64 count)
{
	struct address_space *mapping = inode->i_mapping;
	unsigned long *bitmap;
	u64 done;

	wp_shared_mapping_range(mapping, first, count);
	bitmap = kmalloc(PAGE_SIZE, GFP_KERNEL);
	if (!bitmap) {
		virtax_zap(inode, first, count);
		return;
	}
	for (done = 0; done < count; done += VIRTAX_CLEANED_AT_ONCE) {
		pgoff_t at = first + done, start = 0, end = 0;
		pgoff_t pages = min_t(u64, count - done, VIRTAX_CLEANED_AT_ONCE);

		clean_record_shared_mapping_range(mapping, at, pages, at, bitmap, &start, &end);
		cond_resched();
	}
	kfree(bitmap);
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

#include <linux/fadvise.h>
#include <linux/fs.h>
#include <linux/bvec.h>
#include <linux/highmem.h>
#include <linux/pagemap.h>
#include <linux/slab.h>
#include <linux/uio.h>

#include "virtax.h"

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
	if (read >= 0 && read < PAGE_SIZE)
		memset(address + read, 0, PAGE_SIZE - read);
	kunmap_local(address);
	return read < 0 ? read : 1;
}

bool virtax_file_data(struct file *file, u64 from, u64 *data, u64 *hole)
{
	loff_t start = vfs_llseek(file, (loff_t)from << PAGE_SHIFT, SEEK_DATA);
	loff_t end;

	if (start < 0)
		return false;
	end = vfs_llseek(file, start, SEEK_HOLE);
	if (end < 0)
		return false;
	*data = start >> PAGE_SHIFT;
	*hole = (end + PAGE_SIZE - 1) >> PAGE_SHIFT;
	return true;
}

struct file *virtax_file_open_away(const char *path, u64 *size)
{
	struct file *file = filp_open(path, O_RDWR | O_LARGEFILE, 0);

	if (IS_ERR(file))
		return NULL;
	vfs_fadvise(file, 0, 0, POSIX_FADV_RANDOM);
	filemap_write_and_wait(file->f_mapping);
#if VIRTAX_CAN_ORDER_FOLIOS
	mapping_set_folio_order_range(file->f_mapping, 0, 0);
#endif
	invalidate_mapping_pages(file->f_mapping, 0, -1);
	*size = i_size_read(file_inode(file));
	return file;
}

static int virtax_file_page_io(struct file *file, u64 index, struct page *page, bool write)
{
	struct bio_vec vector;
	struct iov_iter iterator;
	loff_t position = (loff_t)index << PAGE_SHIFT;
	ssize_t done;

	bvec_set_page(&vector, page, PAGE_SIZE, 0);
	iov_iter_bvec(&iterator, write ? ITER_SOURCE : ITER_DEST, &vector, 1, PAGE_SIZE);
	done = write ? vfs_iter_write(file, &iterator, &position, 0) : vfs_iter_read(file, &iterator, &position, 0);
	if (done < 0)
		return done;
	return done == PAGE_SIZE ? 0 : -EIO;
}

int virtax_file_write_at(struct file *file, u64 index, struct page *page)
{
	return virtax_file_page_io(file, index, page, true);
}

int virtax_file_read_at(struct file *file, u64 index, struct page *page)
{
	int error = virtax_file_page_io(file, index, page, false);

	invalidate_mapping_pages(file->f_mapping, index, index);
	return error;
}

/*
 * A run's vectors take 16 bytes a page, 1 KiB for a run of 64: too much for
 * a stack a fault may reach deep in a system call's own. They are allocated
 * for each run, and the run goes to or from the file in one call, as one
 * I/O; only when that allocation fails do they go on the stack, this many
 * pages a call, one call after the other.
 */
#define VIRTAX_RUN_VECTORS 32

static int virtax_file_run_part(struct file *file, loff_t *position, struct bio_vec *vectors,
				struct page **pages, u32 count, bool write)
{
	size_t bytes = (size_t)count << PAGE_SHIFT;
	struct iov_iter iterator;
	ssize_t done;
	u32 at;

	for (at = 0; at < count; at++)
		bvec_set_page(&vectors[at], pages[at], PAGE_SIZE, 0);
	iov_iter_bvec(&iterator, write ? ITER_SOURCE : ITER_DEST, vectors, count, bytes);
	if (write)
		done = vfs_iter_write(file, &iterator, position, 0);
	else
		done = vfs_iter_read(file, &iterator, position, 0);
	if (done < 0)
		return done;
	return done == (ssize_t)bytes ? 0 : -EIO;
}

static int virtax_file_run_io(struct file *file, u64 first, struct page **pages, u32 count, bool write)
{
	struct bio_vec few[VIRTAX_RUN_VECTORS];
	struct bio_vec *vectors;
	loff_t position = (loff_t)first << PAGE_SHIFT;
	u32 moved;
	int error;

	if (count == 0 || count > VIRTAX_RUN_PAGES)
		return -EINVAL;
	vectors = kmalloc_array(count, sizeof(*vectors), GFP_KERNEL | __GFP_NOWARN);
	if (vectors) {
		error = virtax_file_run_part(file, &position, vectors, pages, count, write);
		kfree(vectors);
		return error;
	}
	for (moved = 0; moved < count; moved += VIRTAX_RUN_VECTORS) {
		error = virtax_file_run_part(file, &position, few, pages + moved,
					     min_t(u32, count - moved, VIRTAX_RUN_VECTORS), write);
		if (error)
			return error;
	}
	return 0;
}

int virtax_file_write_run(struct file *file, u64 first, struct page **pages, u32 count)
{
	return virtax_file_run_io(file, first, pages, count, true);
}

int virtax_file_read_run(struct file *file, u64 first, struct page **pages, u32 count)
{
	return virtax_file_run_io(file, first, pages, count, false);
}

int virtax_file_start(struct file *file, u64 first, u64 last)
{
	return filemap_fdatawrite_range(file->f_mapping, (loff_t)first << PAGE_SHIFT,
					((loff_t)(last + 1) << PAGE_SHIFT) - 1);
}

/*
 * Waits for the run's write-back, and only its failure fails the batch. The
 * written pages then leave the host's cache where they can: one the file
 * system cannot let go of yet stays, counted in the cache's bound
 * (virtax_file_cached), and is tidied later (virtax_file_tidy).
 */
int virtax_file_finish(struct file *file, u64 first, u64 last)
{
	struct address_space *mapping = file->f_mapping;
	int error = filemap_fdatawait_range(mapping, (loff_t)first << PAGE_SHIFT,
					    ((loff_t)(last + 1) << PAGE_SHIFT) - 1);

	invalidate_inode_pages2_range(mapping, first, last);
	return error;
}

u64 virtax_file_cached(struct file *file)
{
	return file->f_mapping->nrpages;
}

void virtax_file_tidy(struct file *file, u64 listed)
{
	if (file->f_mapping->nrpages > listed)
		invalidate_mapping_pages(file->f_mapping, 0, -1);
}

struct file *virtax_file_open_direct(const char *path)
{
	struct file *file = filp_open(path, O_RDONLY | O_LARGEFILE | O_DIRECT, 0);

	return IS_ERR(file) ? NULL : file;
}

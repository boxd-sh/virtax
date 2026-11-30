#include <linux/fs.h>
#include <linux/highmem.h>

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

#ifndef VIRTAX_ABI_H
#define VIRTAX_ABI_H

#include <linux/ioctl.h>
#include <linux/types.h>

#define VIRTAX_NAME_SIZE 64
#define VIRTAX_NO_SUCH_MEMORY 5
#define VIRTAX_KIND 'x'

struct virtax_open {
	char layer[VIRTAX_NAME_SIZE];
	u64 size;
	u32 failure;
	u32 reserved;
};

struct virtax_runs {
	u64 runs;
	u64 capacity;
	u64 count;
};

struct virtax_take {
	char memory[VIRTAX_NAME_SIZE];
	u64 size;
	u32 failure;
	u32 reserved;
};

#define VIRTAX_MEMORY_TAKE _IOWR(VIRTAX_KIND, 1, struct virtax_take)

#define VIRTAX_STORAGE_OUTGOING _IOWR(VIRTAX_KIND, 1, struct virtax_open)
#define VIRTAX_STORAGE_INCOMING _IOWR(VIRTAX_KIND, 2, struct virtax_open)
#define VIRTAX_STORAGE_PAGES _IOWR(VIRTAX_KIND, 3, struct virtax_runs)
#define VIRTAX_STORAGE_FINISH _IO(VIRTAX_KIND, 4)

#endif

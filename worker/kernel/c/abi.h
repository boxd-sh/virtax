#ifndef VIRTAX_ABI_H
#define VIRTAX_ABI_H

#include <linux/ioctl.h>
#include <linux/types.h>

#define VIRTAX_NAME_SIZE 64
#define VIRTAX_NO_SUCH_MEMORY 5

struct virtax_take {
	char memory[VIRTAX_NAME_SIZE];
	u64 size;
	u32 failure;
	u32 reserved;
};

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

#define VIRTAX_TAKE _IOWR('x', 1, struct virtax_take)
#define VIRTAX_OUTGOING _IOWR('x', 1, struct virtax_open)
#define VIRTAX_INCOMING _IOWR('x', 2, struct virtax_open)
#define VIRTAX_PAGES _IOWR('x', 3, struct virtax_runs)
#define VIRTAX_FINISH _IO('x', 4)

#endif

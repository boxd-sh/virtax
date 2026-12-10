/*
 * The module's Zig, as the C that Zig writes out of it (host.c, made by the
 * build, never kept), compiled by the kernel's own build with the kernel's
 * compiler. zig.h tests attributes by name, and the kernel names noinline as
 * a macro; zig.h's atomics are the compiler's builtins, not <stdatomic.h>,
 * which a kernel build does not have.
 */
#undef noinline
#define __STDC_NO_ATOMICS__ 1
#include "host.c"

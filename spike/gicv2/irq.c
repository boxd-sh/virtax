// A VM with KVM's vGICv2 and no ITS: one irqfd routed to an SPI as an
// irqchip pin (KVM_IRQ_ROUTING_IRQCHIP, arch/arm64/kvm/vgic/vgic-irqfd.c),
// and a GICv2m frame emulated here, as a vmm would: the guest reads the
// frame's MSI_TYPER and writes an SPI's number to MSI_SETSPI_NS, which
// becomes that SPI (drivers/irqchip/irq-gic-v2m.c is the guest's side).
// The guest is a few instructions below: it sets the distributor and its
// CPU interface up, says it is ready, and reports each interrupt it takes.
#include <errno.h>
#include <fcntl.h>
#include <linux/kvm.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/eventfd.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

#define RAM 0x40000000ULL
#define RAM_SIZE 0x10000ULL
#define DIST 0x08000000ULL
#define CPU 0x08010000ULL
#define V2M 0x08020000ULL
#define REPORT 0x0a000000ULL

#define V2M_MSI_TYPER 0x008
#define V2M_MSI_SETSPI_NS 0x040
#define V2M_MSI_IIDR 0xfcc
#define V2M_FIRST_SPI 64
#define V2M_SPIS 64

#define IRQFD_SPI 40
#define IRQFD_GSI 1

extern const unsigned char guest_start[], guest_end[];

// The guest: x1 the distributor, x3 its CPU interface, x5 the v2m frame,
// x6 where it reports. It reports 1 once set up, the frame's MSI_TYPER,
// then each interrupt's id as it takes it, and 2 once it has taken two.
__asm__(".text\n"
        ".balign 4096\n"
        ".global guest_start\n"
        "guest_start:\n"
        "  adr x0, vectors\n"
        "  msr vbar_el1, x0\n"
        "  isb\n"
        "  movz x1, #0x0800, lsl #16\n"
        "  movz x3, #0x0801, lsl #16\n"
        "  movz x5, #0x0802, lsl #16\n"
        "  movz x6, #0x0a00, lsl #16\n"
        "  mov x20, #0\n"
        // Each SPI: enabled, a priority, CPU 0 its target, edge-triggered.
        "  mov w2, #(1 << (40 - 32))\n"
        "  str w2, [x1, #0x104]\n"
        "  mov w2, #1\n"
        "  str w2, [x1, #0x108]\n"
        "  mov w2, #0xa0\n"
        "  strb w2, [x1, #(0x400 + 40)]\n"
        "  strb w2, [x1, #(0x400 + 64)]\n"
        "  mov w2, #1\n"
        "  strb w2, [x1, #(0x800 + 40)]\n"
        "  strb w2, [x1, #(0x800 + 64)]\n"
        "  mov w2, #(2 << 16)\n"
        "  str w2, [x1, #0xc08]\n"
        "  mov w2, #2\n"
        "  str w2, [x1, #0xc10]\n"
        "  mov w2, #1\n"
        "  str w2, [x1, #0x0]\n"
        "  mov w2, #0xff\n"
        "  str w2, [x3, #0x4]\n"
        "  mov w2, #1\n"
        "  str w2, [x3, #0x0]\n"
        // Ready: the host fires the irqfd now.
        "  mov w2, #1\n"
        "  str w2, [x6]\n"
        // The v2m frame: its MSI_TYPER reported, then SPI 64 asked for as a
        // device's message would ask for it.
        "  ldr w2, [x5, #0x8]\n"
        "  str w2, [x6]\n"
        "  mov w2, #64\n"
        "  str w2, [x5, #0x40]\n"
        "  msr daifclr, #2\n"
        // The count is looked at before each wait: an interrupt taken just
        // before the wfi returns to it, and nothing would wake it again.
        "1:\n"
        "  cmp x20, #2\n"
        "  b.ge 3f\n"
        "  wfi\n"
        "  b 1b\n"
        "3:\n"
        "  mov w2, #2\n"
        "  str w2, [x6]\n"
        "2: b 2b\n"
        ".balign 2048\n"
        "vectors:\n"
        ".rept 4\n"
        ".balign 128\n"
        "  b .\n"
        ".endr\n"
        // Current EL with SPx: synchronous, IRQ, FIQ, SError.
        ".balign 128\n"
        "  b .\n"
        ".balign 128\n"
        "  ldr w4, [x3, #0xc]\n"
        "  orr w7, w4, #0x1000\n"
        "  str w7, [x6]\n"
        "  str w4, [x3, #0x10]\n"
        "  add x20, x20, #1\n"
        "  eret\n"
        ".balign 128\n"
        "  b .\n"
        ".balign 128\n"
        "  b .\n"
        ".rept 8\n"
        ".balign 128\n"
        "  b .\n"
        ".endr\n"
        ".global guest_end\n"
        "guest_end:\n"
        ".previous\n");

static void fail(const char *what) {
    fprintf(stderr, "irq: %s: %s\n", what, strerror(errno));
    exit(1);
}

static double now(void) {
    struct timespec at;
    clock_gettime(CLOCK_MONOTONIC, &at);
    return (double)at.tv_sec + (double)at.tv_nsec / 1e9;
}

static void attr(int device, uint32_t group, uint64_t which, void *value) {
    struct kvm_device_attr set = {.group = group, .attr = which, .addr = (uint64_t)(uintptr_t)value};
    if (ioctl(device, KVM_SET_DEVICE_ATTR, &set) < 0) fail("KVM_SET_DEVICE_ATTR");
}

static void core(int vcpu, uint64_t id, uint64_t value) {
    struct kvm_one_reg reg = {.id = id, .addr = (uint64_t)(uintptr_t)&value};
    if (ioctl(vcpu, KVM_SET_ONE_REG, &reg) < 0) fail("KVM_SET_ONE_REG");
}

#define CORE(field) \
    (KVM_REG_ARM64 | KVM_REG_SIZE_U64 | KVM_REG_ARM_CORE | (offsetof(struct kvm_regs, field) / sizeof(uint32_t)))

int main(void) {
    double started = now();
    int kvm = open("/dev/kvm", O_RDWR | O_CLOEXEC);
    if (kvm < 0) fail("/dev/kvm");
    int vm = ioctl(kvm, KVM_CREATE_VM, 0);
    if (vm < 0) fail("KVM_CREATE_VM");

    void *ram = mmap(NULL, RAM_SIZE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (ram == MAP_FAILED) fail("mmap");
    memcpy(ram, guest_start, (size_t)(guest_end - guest_start));
    struct kvm_userspace_memory_region region = {
        .slot = 0, .guest_phys_addr = RAM, .memory_size = RAM_SIZE, .userspace_addr = (uint64_t)(uintptr_t)ram};
    if (ioctl(vm, KVM_SET_USER_MEMORY_REGION, &region) < 0) fail("KVM_SET_USER_MEMORY_REGION");

    struct kvm_create_device gic = {.type = KVM_DEV_TYPE_ARM_VGIC_V2};
    if (ioctl(vm, KVM_CREATE_DEVICE, &gic) < 0) fail("KVM_CREATE_DEVICE vgic-v2");
    uint64_t dist = DIST, cpu = CPU;
    attr(gic.fd, KVM_DEV_ARM_VGIC_GRP_ADDR, KVM_VGIC_V2_ADDR_TYPE_DIST, &dist);
    attr(gic.fd, KVM_DEV_ARM_VGIC_GRP_ADDR, KVM_VGIC_V2_ADDR_TYPE_CPU, &cpu);
    uint32_t lines = 128;
    attr(gic.fd, KVM_DEV_ARM_VGIC_GRP_NR_IRQS, 0, &lines);

    int vcpu = ioctl(vm, KVM_CREATE_VCPU, 0);
    if (vcpu < 0) fail("KVM_CREATE_VCPU");
    struct kvm_vcpu_init init;
    if (ioctl(vm, KVM_ARM_PREFERRED_TARGET, &init) < 0) fail("KVM_ARM_PREFERRED_TARGET");
    if (ioctl(vcpu, KVM_ARM_VCPU_INIT, &init) < 0) fail("KVM_ARM_VCPU_INIT");
    attr(gic.fd, KVM_DEV_ARM_VGIC_GRP_CTRL, KVM_DEV_ARM_VGIC_CTRL_INIT, NULL);

    // The irqfd's route: an irqchip pin, which is SPI (pin + 32).
    struct {
        struct kvm_irq_routing table;
        struct kvm_irq_routing_entry entries[1];
    } routing = {.table = {.nr = 1}};
    routing.entries[0] = (struct kvm_irq_routing_entry){
        .gsi = IRQFD_GSI, .type = KVM_IRQ_ROUTING_IRQCHIP, .u.irqchip = {.irqchip = 0, .pin = IRQFD_SPI - 32}};
    if (ioctl(vm, KVM_SET_GSI_ROUTING, &routing) < 0) fail("KVM_SET_GSI_ROUTING");
    int event = eventfd(0, EFD_CLOEXEC);
    struct kvm_irqfd irqfd = {.fd = (uint32_t)event, .gsi = IRQFD_GSI};
    if (ioctl(vm, KVM_IRQFD, &irqfd) < 0) fail("KVM_IRQFD");

    core(vcpu, CORE(regs.pc), RAM);
    core(vcpu, CORE(regs.pstate), 0x3c5);

    int size = ioctl(kvm, KVM_GET_VCPU_MMAP_SIZE, 0);
    struct kvm_run *run = mmap(NULL, (size_t)size, PROT_READ | PROT_WRITE, MAP_SHARED, vcpu, 0);
    if (run == MAP_FAILED) fail("mmap kvm_run");
    printf("irq: made in %.3f s: vGICv2 at %#llx/%#llx, irqfd on gsi %d routed to SPI %d, v2m frame at %#llx (SPIs %d-%d)\n",
           now() - started, DIST, CPU, IRQFD_GSI, IRQFD_SPI, V2M, V2M_FIRST_SPI, V2M_FIRST_SPI + V2M_SPIS - 1);

    int taken[2] = {0, 0}, count = 0;
    for (int exits = 0; exits < 1000; exits++) {
        if (ioctl(vcpu, KVM_RUN, 0) < 0 && errno != EINTR) fail("KVM_RUN");
        if (run->exit_reason != KVM_EXIT_MMIO) {
            fprintf(stderr, "irq: exit %u\n", run->exit_reason);
            return 1;
        }
        uint64_t at = run->mmio.phys_addr;
        uint32_t value = 0;
        memcpy(&value, run->mmio.data, run->mmio.len < 4 ? run->mmio.len : 4);
        if (at == REPORT && run->mmio.is_write) {
            if (value == 1) {
                uint64_t one = 1;
                if (write(event, &one, sizeof one) != sizeof one) fail("eventfd");
                printf("irq: the guest is set up; the irqfd is signalled\n");
            } else if (value == 2) {
                printf("irq: the guest took %d interrupts: SPI %d (irqfd) and SPI %d (v2m); in %.3f s\n", count,
                       taken[0], taken[1], now() - started);
                return (taken[0] == IRQFD_SPI && taken[1] == 64) || (taken[0] == 64 && taken[1] == IRQFD_SPI) ? 0 : 1;
            } else if (value & 0x1000) {
                uint32_t id = value & 0x3ff;
                printf("irq: the guest took interrupt %u\n", id);
                if (count < 2) taken[count] = (int)id;
                count++;
            } else {
                printf("irq: the guest read the frame's MSI_TYPER as %#x (first SPI %u, %u SPIs)\n", value,
                       (value >> 16) & 0x3ff, value & 0x3ff);
            }
        } else if (at >= V2M && at < V2M + 0x1000) {
            uint64_t offset = at - V2M;
            if (!run->mmio.is_write) {
                uint32_t answer = 0;
                if (offset == V2M_MSI_TYPER) answer = (V2M_FIRST_SPI << 16) | V2M_SPIS;
                if (offset == V2M_MSI_IIDR) answer = 0;
                memcpy(run->mmio.data, &answer, sizeof answer);
            } else if (offset == V2M_MSI_SETSPI_NS && value >= V2M_FIRST_SPI && value < V2M_FIRST_SPI + V2M_SPIS) {
                // A message to the frame is its SPI, edge-raised.
                struct kvm_irq_level line = {.irq = (KVM_ARM_IRQ_TYPE_SPI << KVM_ARM_IRQ_TYPE_SHIFT) | value,
                                             .level = 1};
                if (ioctl(vm, KVM_IRQ_LINE, &line) < 0) fail("KVM_IRQ_LINE");
                line.level = 0;
                if (ioctl(vm, KVM_IRQ_LINE, &line) < 0) fail("KVM_IRQ_LINE");
                printf("irq: the v2m frame took a message for SPI %u\n", value);
            }
        } else {
            fprintf(stderr, "irq: mmio at %#llx\n", (unsigned long long)at);
            return 1;
        }
    }
    fprintf(stderr, "irq: no end\n");
    return 1;
}

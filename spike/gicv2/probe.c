// Which interrupt controllers this host's KVM offers a new VM: asked with
// KVM_CREATE_DEVICE in test mode, as worker/bin/src/gic.rs asks it, so
// nothing is made and nothing is kept (virt/kvm/kvm_main.c: with
// KVM_CREATE_DEVICE_TEST the kernel only looks the device type up).
#include <fcntl.h>
#include <linux/kvm.h>
#include <stdio.h>
#include <sys/ioctl.h>
#include <unistd.h>

static int offered(int vm, unsigned type) {
    struct kvm_create_device asked = {.type = type, .flags = KVM_CREATE_DEVICE_TEST};
    return ioctl(vm, KVM_CREATE_DEVICE, &asked) == 0;
}

int main(void) {
    int kvm = open("/dev/kvm", O_RDWR | O_CLOEXEC);
    if (kvm < 0) {
        perror("/dev/kvm");
        return 1;
    }
    int vm = ioctl(kvm, KVM_CREATE_VM, 0);
    if (vm < 0) {
        perror("KVM_CREATE_VM");
        return 1;
    }
    printf("probe: vgic-v2 %s\n", offered(vm, KVM_DEV_TYPE_ARM_VGIC_V2) ? "offered" : "refused");
    printf("probe: vgic-v3 %s\n", offered(vm, KVM_DEV_TYPE_ARM_VGIC_V3) ? "offered" : "refused");
    printf("probe: vgic-its %s\n", offered(vm, KVM_DEV_TYPE_ARM_VGIC_ITS) ? "offered" : "refused");
    printf("probe: KVM_CAP_MSI_DEVID %d, KVM_CAP_SIGNAL_MSI %d, KVM_CAP_IRQFD %d, KVM_CAP_IRQ_ROUTING %d\n",
           ioctl(vm, KVM_CHECK_EXTENSION, KVM_CAP_MSI_DEVID),
           ioctl(vm, KVM_CHECK_EXTENSION, KVM_CAP_SIGNAL_MSI),
           ioctl(vm, KVM_CHECK_EXTENSION, KVM_CAP_IRQFD),
           ioctl(vm, KVM_CHECK_EXTENSION, KVM_CAP_IRQ_ROUTING));
    return 0;
}

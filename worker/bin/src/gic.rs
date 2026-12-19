//! Whether this host can give an arm64 machine its interrupt controller: a
//! GICv3 with its ITS, as the host's KVM offers them. Every arm64 machine has
//! one, so a host without it runs no machine, and its worker says it is held
//! up and takes none (onArm64 in the spec's vmm).

/// What the worker says holds it up on a host whose KVM offers no GICv3 with
/// an ITS.
pub const NONE_HELD: &str = "this host has no GICv3 with an ITS, so it runs no machine";

/// What holds this worker up for its interrupt controller: on arm64, the
/// words of [`NONE_HELD`] when the host's KVM cannot make a GICv3 and an ITS,
/// or cannot be asked; none on x86-64, which needs neither.
pub fn held() -> Option<String> {
    (!offered()).then(|| String::from(NONE_HELD))
}

#[cfg(not(target_arch = "aarch64"))]
fn offered() -> bool {
    true
}

/// Whether the host's KVM makes a GICv3 and its ITS: asked of a new VM by
/// test, so that nothing is made and nothing is kept.
#[cfg(target_arch = "aarch64")]
fn offered() -> bool {
    kvm::offers(&[kvm::VGIC_V3, kvm::VGIC_ITS]).unwrap_or(false)
}

#[cfg(target_arch = "aarch64")]
mod kvm {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    /// KVM's device types, as linux/kvm.h numbers them.
    pub const VGIC_V3: u32 = 7;
    pub const VGIC_ITS: u32 = 8;
    const CREATE_DEVICE_TEST: u32 = 1;

    /// What KVM_CREATE_DEVICE is handed.
    #[repr(C)]
    struct CreateDevice {
        kind: u32,
        fd: u32,
        flags: u32,
    }

    const KVMIO: u64 = 0xAE;
    /// _IO(KVMIO, 0x01).
    const KVM_CREATE_VM: u64 = (KVMIO << 8) | 0x01;
    /// _IOWR(KVMIO, 0xe0, struct kvm_create_device), 12 bytes.
    const KVM_CREATE_DEVICE: u64 = (3 << 30) | (12 << 16) | (KVMIO << 8) | 0xe0;

    /// Whether a new VM of this host's KVM can make each of `kinds`, asked by
    /// test: the kernel says whether it could, and makes nothing.
    pub fn offers(kinds: &[u32]) -> std::io::Result<bool> {
        let kvm = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/kvm")?;
        // SAFETY: KVM_CREATE_VM takes a machine type by value and returns a
        // new file descriptor, or -1.
        let vm = unsafe { libc::ioctl(kvm.as_raw_fd(), KVM_CREATE_VM as libc::c_ulong, 0) };
        if vm < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: the descriptor was just returned to us and nothing else
        // owns it.
        let vm = unsafe { OwnedFd::from_raw_fd(vm) };
        Ok(kinds.iter().all(|kind| {
            let mut asked = CreateDevice {
                kind: *kind,
                fd: 0,
                flags: CREATE_DEVICE_TEST,
            };
            // SAFETY: the argument is a kvm_create_device that lives for the
            // call; with the test flag the kernel writes nothing back.
            let answer = unsafe {
                libc::ioctl(
                    vm.as_raw_fd(),
                    KVM_CREATE_DEVICE as libc::c_ulong,
                    std::ptr::from_mut(&mut asked),
                )
            };
            answer == 0
        }))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_x86_64_host_is_never_held_for_its_interrupt_controller() {
        if cfg!(not(target_arch = "aarch64")) {
            assert_eq!(super::held(), None);
        }
    }

    /// On an arm64 host whose KVM this test can open, as every worker's host
    /// can for the worker, the kernel is asked for real: a host with a GICv3 and its ITS, as the arm
    /// hosts virtax is tried on have, is not held.
    #[cfg(target_arch = "aarch64")]
    #[test]
    fn an_arm64_host_with_a_gicv3_and_its_its_is_not_held() {
        if let Err(error) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/kvm")
        {
            eprintln!("skipped: cannot open /dev/kvm: {error}");
            return;
        }
        assert_eq!(
            super::kvm::offers(&[super::kvm::VGIC_V3, super::kvm::VGIC_ITS]).ok(),
            Some(true)
        );
        assert_eq!(super::held(), None);
    }

    #[test]
    fn the_words_say_what_is_missing_and_what_follows() {
        assert_eq!(
            super::NONE_HELD,
            "this host has no GICv3 with an ITS, so it runs no machine"
        );
    }
}

//! A vmm told what its host's KVM carries and gives makes no machine of its
//! own to learn it: no start of its machine and no hold of it asks KVM again.

use tonic::Request;
use virtax_vmm::proto::HoldingRequest;
use virtax_vmm::proto::vmm_server::Vmm as _;

/// Told, it makes none over what its starts ask of what the host shows and
/// over a hold that asks for the MSRs a state carries, as a move's does.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "asks KVM: needs /dev/kvm"]
async fn a_vmm_told_what_its_host_carries_makes_no_machine_to_learn_it() {
    use virtax_vmm::vm::arch;
    // The vmm as built, or the one VIRTAX_TRY_VMM names, as on a host this
    // test is copied to.
    let vmm = std::env::var_os("VIRTAX_TRY_VMM")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_virtax-vmm").into());
    let words = std::process::Command::new(vmm)
        .arg("--carried-here")
        .output()
        .expect("the vmm says what its host carries");
    assert!(words.status.success());
    let words = String::from_utf8(words.stdout).expect("words");
    arch::given_host(words.trim()).expect("its own words");
    let kvm = kvm_ioctls::Kvm::new().expect("KVM");
    for _ in 0..3 {
        let boot = virtax_vmm::fitting::Boot::Kernel {
            kernel: virtax_machine::HostFile::from(String::from("/nowhere/bzImage")),
            command_line: String::new(),
            initramfs: None,
        };
        arch::shown_here(&kvm, 2, &boot).expect("what a machine started here is shown");
    }
    let stopping = tokio_util::sync::CancellationToken::new();
    let storage = virtax_vmm::storage::Storage::new(
        std::path::Path::new("/nonexistent/blocks.sock"),
        tokio::runtime::Handle::current(),
    );
    let orders = virtax_vmm::orders::Orders::new(storage, std::env::temp_dir(), stopping);
    let _ = orders
        .holding(Request::new(HoldingRequest { msrs: true }))
        .await
        .expect("a hold answers");
    assert_eq!(arch::scratch_machines(), 0, "no machine made to learn it");
    let told = words
        .trim()
        .split(' ')
        .find_map(|field| field.strip_prefix("msrs="))
        .expect("msrs");
    let read: Vec<String> = arch::msrs_carried()
        .iter()
        .map(|msr| format!("{msr:x}"))
        .collect();
    let read = if read.is_empty() {
        "none".to_owned()
    } else {
        read.join(",")
    };
    assert_eq!(read, told, "what a hold reads is what it was told");
}

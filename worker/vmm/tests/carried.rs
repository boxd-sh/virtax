//! A vmm told what its host's KVM carries makes no machine of its own to
//! learn it: no start of its machine asks KVM again.

/// Told, it makes none, whatever its starts ask of what the host shows.
#[test]
#[ignore = "asks KVM: needs /dev/kvm"]
fn a_vmm_told_what_its_host_carries_makes_no_machine_to_learn_it() {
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
    arch::given_carried(words.trim()).expect("its own words");
    let kvm = kvm_ioctls::Kvm::new().expect("KVM");
    for _ in 0..3 {
        arch::shown_here(&kvm, 2).expect("what a machine started here is shown");
    }
    assert_eq!(arch::scratch_machines(), 0, "no machine made to learn it");
    assert_eq!(arch::carried_words(), words.trim(), "what it was told");
}

pub fn programs() -> &'static [u8] {
    aya::include_bytes_aligned!(concat!(env!("OUT_DIR"), "/virtax-worker-ebpf"))
}

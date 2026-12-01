#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the programs are attached once their routes are decided"
    )
)]
pub fn programs() -> &'static [u8] {
    aya::include_bytes_aligned!(concat!(env!("OUT_DIR"), "/virtax-worker-ebpf"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn both_packet_programs_are_built_in() {
        let object = aya_obj::Object::parse(super::programs()).unwrap();
        let mut names: Vec<&str> = object.programs.keys().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            ["at_the_machine", "from_other_hosts", "from_this_host"]
        );
    }
}

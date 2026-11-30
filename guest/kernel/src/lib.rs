#[cfg(test)]
mod tests {
    #[test]
    fn the_module_is_built_from_the_c_and_the_zig() {
        let module = std::fs::read(concat!(env!("OUT_DIR"), "/module/virtax_guest.ko")).unwrap();
        assert!(module.starts_with(b"\x7fELF"));
        for wanted in [&b"license=GPL"[..], b"vermagic=", b"virtax_guest_ready"] {
            assert!(module.windows(wanted.len()).any(|window| window == wanted));
        }
    }
}

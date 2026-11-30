use std::ffi::c_char;

unsafe extern "C" {
    fn virtax_images_go_version(buffer: *mut c_char, size: usize) -> usize;
}

pub fn go_version() -> String {
    let mut buffer = [0u8; 64];
    // SAFETY: the Go side writes at most `size` bytes into `buffer` and returns how many it wrote.
    let written = unsafe { virtax_images_go_version(buffer.as_mut_ptr().cast(), buffer.len()) };
    String::from_utf8_lossy(&buffer[..written.min(buffer.len())]).into_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_go_library_is_linked_in_and_answers() {
        assert!(super::go_version().starts_with("go"));
    }
}

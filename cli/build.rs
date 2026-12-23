//! vx's main thread is given on Windows the stack Linux and macOS give it, 8 MiB, where Windows gives 1 MiB.

fn main() {
    let windows = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows");
    match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
        Ok("msvc") if windows => println!("cargo:rustc-link-arg-bins=/STACK:8388608"),
        Ok("gnu") if windows => println!("cargo:rustc-link-arg-bins=-Wl,--stack,8388608"),
        _ => {}
    }
}

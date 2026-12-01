fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_FEATURE_GUEST").is_some() {
        println!("cargo::rustc-link-arg-bins=-Wl,--dynamic-linker=/init/lib/ld-linux-x86-64.so.2");
        println!("cargo::rustc-link-arg-bins=-Wl,-rpath,/init/lib:/virtax/init/lib");
        println!("cargo::rustc-link-arg-cdylib=-Wl,-rpath,/init/lib:/virtax/init/lib");
    }
}

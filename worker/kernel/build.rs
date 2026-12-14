use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "src/frames.rs"]
mod frames;

const MODULE: &str = "virtax_host";
const SOURCES: [&str; 3] = ["Kbuild", "c", "zig"];
const HEADERS: &str = "VIRTAX_KERNEL_HEADERS";
/// Set to 1 by the module's test rigs only: the module is built with the
/// parameters its tests drive (`fail_writebacks`, `hold_writebacks`). Unset,
/// it has neither; a release never sets it.
const TEST_HOOKS: &str = "VIRTAX_MODULE_TEST_HOOKS";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-env-changed={HEADERS}");
    println!("cargo::rerun-if-env-changed={TEST_HOOKS}");
    let hooks = match std::env::var_os(TEST_HOOKS) {
        None => false,
        Some(set) if set == "1" => true,
        Some(other) => {
            return Err(format!("{TEST_HOOKS} is 1 or unset, not {}", other.display()).into());
        }
    };
    let out = PathBuf::from(std::env::var("OUT_DIR")?).join("module");
    std::fs::create_dir_all(&out)?;
    println!("cargo::rerun-if-changed=src/frames.rs");
    for source in SOURCES {
        println!("cargo::rerun-if-changed={source}");
        copy(Path::new(source), &out.join(source))?;
    }
    for stale in [
        "host.o",
        ".host.o.cmd",
        "host.o.zig.bc",
        "host.o.ll",
        "host.o.attributed.ll",
    ] {
        match std::fs::remove_file(out.join(stale)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    let started = std::time::SystemTime::now();
    let headers = headers()?;
    for built in ["include/config/kernel.release", "Module.symvers"] {
        println!("cargo::rerun-if-changed={}", headers.join(built).display());
    }
    let clang = clang_version()?;
    let status = Command::new("make")
        .arg("-C")
        .arg(&headers)
        .arg(format!("M={}", out.display()))
        .arg(format!("LLVM=-{}", clang.major))
        .args([
            "CONFIG_CC_IS_GCC=",
            "CONFIG_CC_IS_CLANG=y",
            "CONFIG_GCC_VERSION=0",
            "CONFIG_UBSAN_BOUNDS_STRICT=",
            "CONFIG_FTRACE_MCOUNT_USE_CC=",
            "CONFIG_CC_IMPLICIT_FALLTHROUGH=-Wimplicit-fallthrough",
            // Kconfig asked gcc whether it takes -fmin-function-alignment
            // (gcc 14 and later do); clang does not, and the kernel's
            // Makefile gives it -falign-functions of the same
            // CONFIG_FUNCTION_ALIGNMENT instead, as for a kernel built by
            // clang.
            "CONFIG_CC_HAS_MIN_FUNCTION_ALIGNMENT=",
            "delay-objtool=y",
        ])
        .arg(format!("CONFIG_CLANG_VERSION={}", clang.number()))
        // Always on the command line, so that the builder's environment
        // cannot set it: empty unless the rig asked for the test hooks.
        .arg(format!(
            "VIRTAX_TEST_HOOKS={}",
            if hooks { "y" } else { "" }
        ))
        .arg("modules")
        .status()?;
    if !status.success() {
        return Err(format!(
            "building {MODULE} against {} failed: {status}",
            headers.display()
        )
        .into());
    }
    let zig = out.join("host.o");
    let compiled = std::fs::metadata(&zig)
        .and_then(|zig| zig.modified())
        .map_err(|error| {
            format!(
                "the Zig part of {MODULE} was not compiled ({}): {error}",
                zig.display()
            )
        })?;
    if compiled < started {
        return Err(format!(
            "the Zig part of {MODULE} ({}) is older than this build",
            zig.display()
        )
        .into());
    }
    let module = out.join(format!("{MODULE}.ko"));
    if !module.exists() {
        return Err(format!("{} was not built", module.display()).into());
    }
    // Every build reads the frames of the module it made, and fails on one
    // larger than the kernels' mark or one it cannot read (src/frames.rs);
    // what it read is said in `frames` beside the module.
    let read = frames::read(&disassembled(&module, clang.major)?)
        .map_err(|unreadable| format!("{}: {unreadable}", module.display()))?;
    let said = format!(
        "{MODULE}.ko: {} functions read, {} with a frame, {} of them moving the stack pointer, largest {}\n",
        read.functions,
        read.taken.len(),
        read.moving,
        read.largest()
            .map_or("none".to_owned(), |(name, bytes)| format!("{name} {bytes}"))
    );
    let mut every = read.taken.clone();
    every.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let listed: String = every
        .iter()
        .map(|(name, bytes)| format!("{bytes} {name}\n"))
        .collect();
    std::fs::write(out.join("frames"), format!("{said}{listed}"))?;
    let larger = read.larger();
    if !larger.is_empty() {
        return Err(format!(
            "{} has functions whose stack frame is larger than {} bytes: {}",
            module.display(),
            frames::MOST_FRAME,
            larger
                .iter()
                .map(|(name, bytes)| format!("{name} {bytes}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
        .into());
    }
    Ok(())
}

/// The disassembly of `module`, by the first of llvm-objdump-<llvm>,
/// llvm-objdump and objdump that is here.
fn disassembled(module: &Path, llvm: u32) -> Result<String, Box<dyn std::error::Error>> {
    let output = [
        format!("llvm-objdump-{llvm}"),
        "llvm-objdump".to_owned(),
        "objdump".to_owned(),
    ]
    .iter()
    .find_map(|tool| {
        Command::new(tool)
            .args(["-d", "--no-show-raw-insn"])
            .arg(module)
            .output()
            .ok()
            .filter(|output| output.status.success())
    })
    .ok_or("no objdump here reads the module's frames (llvm-objdump or objdump)")?;
    Ok(String::from_utf8(output.stdout)?)
}

fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    if !from.is_dir() {
        return std::fs::copy(from, to).map(drop);
    }
    if to.exists() {
        std::fs::remove_dir_all(to)?;
    }
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        copy(&entry.path(), &to.join(entry.file_name()))?;
    }
    Ok(())
}

fn headers() -> Result<PathBuf, Box<dyn std::error::Error>> {
    if let Some(chosen) = std::env::var_os(HEADERS) {
        return Ok(PathBuf::from(chosen));
    }
    let running = std::fs::read_to_string("/proc/sys/kernel/osrelease")?;
    let modules = Path::new("/lib/modules");
    let own = modules.join(running.trim()).join("build");
    if own.exists() {
        return Ok(own);
    }
    let mut installed: Vec<PathBuf> = std::fs::read_dir(modules)?
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("build"))
        .filter(|build| build.exists())
        .collect();
    installed.sort();
    installed.pop().ok_or_else(|| {
        format!(
            "no kernel headers under {}; set {HEADERS}",
            modules.display()
        )
        .into()
    })
}

struct Clang {
    major: u32,
    minor: u32,
    patch: u32,
}

impl Clang {
    fn number(&self) -> u32 {
        self.major * 10000 + self.minor * 100 + self.patch
    }
}

fn clang_version() -> Result<Clang, Box<dyn std::error::Error>> {
    let output = Command::new("zig").args(["cc", "--version"]).output()?;
    let text = String::from_utf8(output.stdout)?;
    let version = text
        .split_whitespace()
        .skip_while(|word| *word != "version")
        .nth(1)
        .ok_or("zig cc does not say its clang version")?;
    let mut parts = version.split('.').map(str::parse::<u32>);
    match (parts.next(), parts.next(), parts.next()) {
        (Some(Ok(major)), Some(Ok(minor)), Some(Ok(patch))) => Ok(Clang {
            major,
            minor,
            patch,
        }),
        _ => Err(format!("cannot read the clang version {version}").into()),
    }
}

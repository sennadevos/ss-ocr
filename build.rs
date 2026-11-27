//! Links the prebuilt Cactus engine (`libcactus.a`) and LLVM's libc++, both statically, so the
//! finished binary needs nothing but glibc. `scripts/fetch-engine.sh` puts the engine and the
//! model weights in `vendor/`; `CACTUS_LIB_DIR` points at a different directory for the engine.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn fail(message: &str) -> ! {
    for line in message.lines() {
        println!("cargo::error={line}");
    }
    std::process::exit(1);
}

/// Where the compiler, or the usual LLVM install locations, keep the static library `name`.
fn find_static(name: &str) -> Option<PathBuf> {
    let cc = env::var("CC").unwrap_or_else(|_| "cc".into());
    let asked = Command::new(cc).arg(format!("-print-file-name={name}")).output().ok();
    if let Some(path) = asked.map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()))
        && path.is_absolute()
        && path.is_file()
    {
        return Some(path);
    }
    let mut dirs: Vec<PathBuf> = env::var_os("LIBCXX_DIR").map(PathBuf::from).into_iter().collect();
    if let Ok(entries) = std::fs::read_dir("/usr/lib") {
        let mut llvm: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("llvm-"))
            .map(|e| e.path().join("lib"))
            .collect();
        llvm.sort();
        dirs.extend(llvm.into_iter().rev()); // newest first
    }
    dirs.extend(
        [
            "/usr/lib64",
            "/usr/lib/x86_64-linux-gnu",
            "/usr/lib/aarch64-linux-gnu",
            "/usr/lib",
        ]
        .map(PathBuf::from),
    );
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

fn main() {
    for path in [
        "build.rs",
        "shim/libcxx_compat.c",
        "vendor/libcactus.a",
        "vendor/mirage.cact",
    ] {
        println!("cargo::rerun-if-changed={path}");
    }
    println!("cargo::rerun-if-env-changed=CACTUS_LIB_DIR");
    println!("cargo::rerun-if-env-changed=LIBCXX_DIR");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        fail("ss-ocr: only Linux is supported. The engine archive and this build script are Linux-only.");
    }

    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("set by cargo"));
    let engine_dir = env::var_os("CACTUS_LIB_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest.join("vendor"));
    if !engine_dir.join("libcactus.a").is_file() || !Path::new(&manifest.join("vendor/mirage.cact")).is_file() {
        fail(&format!(
            "ss-ocr: the Cactus engine or the Mirage weights are missing (looked in {}).\n\
             Help: run scripts/fetch-engine.sh; it downloads both into vendor/ and checks their SHA-256.",
            engine_dir.display()
        ));
    }
    println!("cargo::rustc-link-search=native={}", engine_dir.display());
    println!("cargo::rustc-link-lib=static=cactus");

    // After the engine archive, so the linker reaches the shim while the reference is open.
    cc::Build::new()
        .file("shim/libcxx_compat.c")
        .warnings(true)
        .compile("cactus_libcxx_compat");

    for lib in ["libc++.a", "libc++abi.a"] {
        let Some(path) = find_static(lib) else {
            fail(&format!(
                "ss-ocr: {lib} not found. The engine is built against LLVM libc++, which is linked in statically.\n\
                 Help: install it (Debian/Ubuntu: apt install libc++-dev libc++abi-dev; Fedora: dnf install libcxx-static libcxxabi-static),\n\
                 or point LIBCXX_DIR at the directory holding it."
            ));
        };
        println!(
            "cargo::rustc-link-search=native={}",
            path.parent().expect("a file has a parent").display()
        );
        println!(
            "cargo::rustc-link-lib=static={}",
            lib.trim_start_matches("lib").trim_end_matches(".a")
        );
    }
}

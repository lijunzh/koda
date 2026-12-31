//! Links what Clang's `@available` needs. whisper.cpp asks it for parts of Metal that
//! older versions of macOS don't have, and rustc leaves Clang's own library out.

use std::env;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let is = |name: &str, value: &str| env::var(name).is_ok_and(|it| it == value);
    if !is("CARGO_CFG_TARGET_OS", "macos") || !is("CARGO_CFG_TARGET_ARCH", "aarch64") {
        return;
    }
    let out = Command::new("clang")
        .arg("--print-runtime-dir")
        .output()
        .expect("run clang, which built whisper.cpp");
    let folder = String::from_utf8_lossy(&out.stdout);
    println!(
        "cargo:rustc-link-arg={}/libclang_rt.osx.a",
        folder.trim_end()
    );
}

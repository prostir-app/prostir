//! Links `prostir.manifest` into the program for Windows. Nothing for other systems.

use std::env;
use std::path::Path;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=prostir.manifest");
    let given = |key: &str| env::var(key).unwrap_or_default();
    if given("CARGO_CFG_TARGET_OS") == "windows" && given("CARGO_CFG_TARGET_ENV") == "msvc" {
        let manifest = Path::new(&given("CARGO_MANIFEST_DIR")).join("prostir.manifest");
        // The program only: its other tests do without.
        println!("cargo::rustc-link-arg-bins=/MANIFEST:EMBED");
        println!(
            "cargo::rustc-link-arg-bins=/MANIFESTINPUT:{}",
            manifest.display()
        );
    }
}

use std::{env, fs, path::PathBuf};

fn main() {
    let rp2350 = env::var_os("CARGO_FEATURE_RP2350").is_some();
    let memory = if rp2350 { "memory-rp2350.x" } else { "memory-rp2040.x" };
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::copy(memory, out.join("memory.x")).unwrap();
    println!("cargo:rustc-link-search={}", out.display());
    println!("cargo:rerun-if-changed={memory}");
    println!("cargo:rustc-link-arg-bins=--nmagic");
    println!("cargo:rustc-link-arg-bins=-Tlink.x");
    if !rp2350 {
        println!("cargo:rustc-link-arg-bins=-Tlink-rp.x");
    }
}

//! Regenerates the checked-in C header and golden vectors.
//! `cargo run -p bbench-protocol --features std --bin bbench-protogen`
#[path = "../../tests/gen/mod.rs"]
mod generate;

fn main() -> std::io::Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    std::fs::write(root.join("c/bbench_protocol.h"), generate::c_header())?;
    // The Arduino builder only sees the library's own folder, so it has a copy.
    std::fs::write(root.join("../fw/arduino/BaudBench/src/bbench_protocol.h"), generate::c_header())?;
    std::fs::write(root.join("vectors/v1.json"), generate::vectors_json())?;
    println!("wrote c/bbench_protocol.h, its copy in the Arduino library and vectors/v1.json");
    Ok(())
}

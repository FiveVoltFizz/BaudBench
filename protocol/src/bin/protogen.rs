//! Regenerates the checked-in C header and golden vectors.
//! `cargo run -p bbench-protocol --features std --bin bbench-protogen`
#[path = "../../tests/gen/mod.rs"]
mod generate;

fn main() -> std::io::Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    std::fs::write(root.join("c/bbench_protocol.h"), generate::c_header())?;
    // Their builders only see the folder they build, so each has a copy.
    for copy in ["arduino/BaudBench/src", "arduino/MegaProbe", "targets/tc375"] {
        std::fs::write(root.join("../fw").join(copy).join("bbench_protocol.h"), generate::c_header())?;
    }
    std::fs::write(root.join("vectors/v1.json"), generate::vectors_json())?;
    println!("wrote c/bbench_protocol.h, its copies in fw and vectors/v1.json");
    Ok(())
}

//! `cargo run -p bbench-flash --example uf2 -- rp2040 firmware.elf firmware.uf2`
use bbench_flash::uf2;

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [chip, from, to] = &args[..] else { panic!("usage: uf2 rp2040|rp2350 <elf> <uf2>") };
    let family = match chip.as_str() {
        "rp2040" => uf2::RP2040,
        "rp2350" => uf2::RP2350,
        _ => panic!("{chip} is neither rp2040 nor rp2350"),
    };
    std::fs::write(to, uf2::from_elf(&std::fs::read(from).unwrap(), family).unwrap()).unwrap();
}

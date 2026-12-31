//! Explorer and the taskbar show the icon inside the .exe.
#![cfg(windows)]

#[test]
fn the_program_holds_every_size_of_the_icon() {
    let exe = std::fs::read(env!("CARGO_BIN_EXE_baudbench")).unwrap();
    let ico = include_bytes!("../icon/out/BaudBench.ico");
    let word = |at: usize| u32::from_le_bytes(ico[at..at + 4].try_into().unwrap()) as usize;
    let count = ico[4] as usize;
    assert!(count > 5);
    for entry in (0..count).map(|i| 6 + 16 * i) {
        let (len, at) = (word(entry + 8), word(entry + 12));
        let image = &ico[at..at + len];
        let first = image[..16].to_vec();
        let found = exe.windows(16).enumerate().any(|(i, w)| w == first && exe[i..].starts_with(image));
        assert!(found, "{} px is missing", ico[entry]);
    }
}

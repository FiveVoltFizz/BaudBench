//! UF2: a file of 512-byte blocks, each with 256 bytes of flash and their address.
//! <https://github.com/microsoft/uf2>

pub const RP2040: u32 = 0xE48B_FF56;
pub const RP2350: u32 = 0xE48B_FF59;

const START: [u32; 2] = [0x0A32_4655, 0x9E5D_5157];
const END: u32 = 0x0AB1_6F30;
const HAS_FAMILY: u32 = 0x2000;
const PAGE: usize = 256;
const SECTOR: u32 = 4096;

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

/// Every block is whole and at least one is for this chip family.
pub fn check(file: &[u8], family: u32) -> Result<(), String> {
    let whole = |b: &[u8]| b.len() == 512 && [word(b, 0), word(b, 4)] == START && word(b, 508) == END;
    if file.is_empty() || !file.chunks(512).all(whole) {
        return Err("This is not a complete UF2 file.".into());
    }
    if !file.chunks(512).any(|b| word(b, 8) & HAS_FAMILY != 0 && word(b, 28) == family) {
        return Err("This file is for another chip.".into());
    }
    Ok(())
}

/// One run of blocks from the first byte to the end of the last sector. The boot code
/// erases whole sectors, so none may be left partly written.
pub fn make(parts: &[(u32, Vec<u8>)], family: u32) -> Vec<u8> {
    let start = parts.iter().map(|p| p.0).min().unwrap_or(0) / SECTOR * SECTOR;
    let end = parts.iter().map(|p| p.0 + p.1.len() as u32).max().unwrap_or(0).next_multiple_of(SECTOR);
    let mut flash = vec![0xFF; (end - start) as usize];
    for (at, data) in parts {
        let at = (at - start) as usize;
        flash[at..at + data.len()].copy_from_slice(data);
    }
    let blocks = (flash.len() / PAGE) as u32;
    let mut out = vec![];
    for (i, page) in flash.chunks(PAGE).enumerate() {
        let at = start + (i * PAGE) as u32;
        for w in [START[0], START[1], HAS_FAMILY, at, PAGE as u32, i as u32, blocks, family] {
            out.extend(w.to_le_bytes());
        }
        out.extend(page);
        out.resize(out.len() + 476 - PAGE, 0);
        out.extend(END.to_le_bytes());
    }
    out
}

/// What a 32-bit ELF file puts in flash, by the address it is stored at.
pub fn from_elf(elf: &[u8], family: u32) -> Result<Vec<u8>, String> {
    if elf.len() < 52 || elf[..6] != *b"\x7FELF\x01\x01" {
        return Err("not a 32-bit little-endian ELF file".into());
    }
    let half = |at: usize| u16::from_le_bytes([elf[at], elf[at + 1]]) as usize;
    let (table, size, count) = (word(elf, 28) as usize, half(42), half(44));
    let mut parts = vec![];
    for h in (0..count).map(|i| table + i * size) {
        let h = elf.get(h..h + 32).ok_or("the program headers are cut off")?;
        let (kind, offset, stored_at, len) = (word(h, 0), word(h, 4) as usize, word(h, 12), word(h, 16) as usize);
        if kind == 1 && len > 0 {
            if !(0x1000_0000..0x1100_0000).contains(&stored_at) {
                return Err(format!("{stored_at:#x} is not in flash"));
            }
            parts.push((stored_at, elf.get(offset..offset + len).ok_or("a segment is cut off")?.to_vec()));
        }
    }
    if parts.is_empty() {
        return Err("nothing to load".into());
    }
    Ok(make(&parts, family))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_cover_whole_sectors_in_order() {
        let f = make(&[(0x1000_0100, vec![1; 10]), (0x1000_1000, vec![2; 1])], RP2040);
        assert_eq!(f.len(), 32 * 512);
        check(&f, RP2040).unwrap();
        assert!(check(&f, RP2350).is_err() && check(&f[..700], RP2040).is_err() && check(b"", RP2040).is_err());
        for (i, b) in f.chunks(512).enumerate() {
            assert_eq!((word(b, 12), word(b, 20), word(b, 24)), (0x1000_0000 + i as u32 * 256, i as u32, 32));
        }
        assert_eq!((f[32], f[512 + 32], f[512 + 42], f[16 * 512 + 32]), (0xFF, 1, 0xFF, 2));
    }

    #[test]
    fn an_elf_file_is_read_by_storage_address() {
        let mut e = vec![0; 200];
        e[..6].copy_from_slice(b"\x7FELF\x01\x01");
        e[28] = 52;
        e[42] = 32;
        e[44] = 1;
        // Runs in RAM, stored in flash.
        for (i, w) in [1u32, 100, 0x2000_0000, 0x1000_0000, 4, 4, 0, 0].iter().enumerate() {
            e[52 + i * 4..56 + i * 4].copy_from_slice(&w.to_le_bytes());
        }
        e[100..104].copy_from_slice(b"data");
        assert_eq!(&from_elf(&e, RP2040).unwrap()[32..36], b"data");
        assert!(from_elf(&e[..60], RP2040).is_err() && from_elf(b"text", RP2040).is_err());
    }
}

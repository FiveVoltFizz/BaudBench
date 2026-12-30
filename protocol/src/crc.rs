//! CRC-16/CCITT-FALSE: poly 0x1021, init 0xFFFF, no reflection, no final XOR.
//! Check value: `crc16(b"123456789") == 0x29B1`.

const fn table() -> [u16; 256] {
    let mut t = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = (i as u16) << 8;
        let mut b = 0;
        while b < 8 {
            c = if c & 0x8000 != 0 { (c << 1) ^ 0x1021 } else { c << 1 };
            b += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}
static TABLE: [u16; 256] = table();

/// Continue a CRC over `data`. Start with `0xFFFF`.
pub fn update(crc: u16, data: &[u8]) -> u16 {
    data.iter().fold(crc, |c, &b| (c << 8) ^ TABLE[((c >> 8) as u8 ^ b) as usize])
}

pub fn crc16(data: &[u8]) -> u16 {
    update(0xFFFF, data)
}

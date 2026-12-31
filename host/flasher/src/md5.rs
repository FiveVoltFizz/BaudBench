//! MD5, which the boot code of Espressif chips uses to confirm what is in flash.
//! It guards against accidents only.

pub fn hex(data: &[u8]) -> String {
    const S: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];
    let k: Vec<u32> = (1..=64).map(|i| ((i as f64).sin().abs() * 4_294_967_296.0) as u32).collect();
    let mut all = data.to_vec();
    all.push(0x80);
    while all.len() % 64 != 56 {
        all.push(0);
    }
    all.extend((data.len() as u64 * 8).to_le_bytes());

    let mut h = [0x6745_2301u32, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476];
    for block in all.as_chunks::<64>().0 {
        let m: Vec<u32> = block.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)).collect();
        let [mut a, mut b, mut c, mut d] = h;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let x = a.wrapping_add(f).wrapping_add(k[i]).wrapping_add(m[g]);
            (a, d, c) = (d, c, b);
            b = b.wrapping_add(x.rotate_left(S[i / 16][i % 4]));
        }
        for (h, x) in h.iter_mut().zip([a, b, c, d]) {
            *h = h.wrapping_add(x);
        }
    }
    h.iter().flat_map(|x| x.to_le_bytes()).map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn known_sums() {
        // From RFC 1321, and lengths around the padding's edges.
        assert_eq!(super::hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(super::hex(b"message digest"), "f96b697d7cb7938d525a2f31aaf161d0");
        assert_eq!(super::hex(&b"1234567890".repeat(8)), "57edf4a22be3c955ac49da2e2107b67a");
        for (n, sum) in SUMS {
            assert_eq!(super::hex(&vec![b'a'; *n]), *sum, "{n}");
        }
    }
    const SUMS: &[(usize, &str)] = &[
        (55, "ef1772b6dff9a122358552954ad0df65"),
        (56, "3b0c8ac703f828b04c6c197006d17218"),
        (57, "652b906d60af96844ebd21b674f35e93"),
        (63, "b06521f39153d618550606be297466d5"),
        (64, "014842d480b571495a4a0363793f7367"),
        (65, "c743a45e0d2e6a95cb859adae0248435"),
        (4096, "21a199c53f422a380e20b162fb6ebe9c"),
    ];
}

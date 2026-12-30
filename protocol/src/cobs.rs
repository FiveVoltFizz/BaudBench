//! Consistent Overhead Byte Stuffing. Encoded data never contains 0x00, which
//! makes 0x00 an unambiguous frame delimiter and lets a receiver resynchronise
//! after any corruption by waiting for the next zero.

/// Streaming encoder: feed the frame in pieces without assembling it first.
pub struct Encoder<'a> {
    out: &'a mut [u8],
    code_at: usize,
    len: usize,
    code: u8,
    overflow: bool,
}

impl<'a> Encoder<'a> {
    pub fn new(out: &'a mut [u8]) -> Self {
        let overflow = out.is_empty();
        Self { out, code_at: 0, len: 1, code: 1, overflow }
    }

    fn close_block(&mut self) {
        if let Some(c) = self.out.get_mut(self.code_at) {
            *c = self.code;
        }
        self.code_at = self.len;
        self.len += 1;
        self.code = 1;
    }

    pub fn push(&mut self, bytes: &[u8]) {
        for &b in bytes {
            // A full block is closed lazily, so data ending exactly on a block
            // boundary does not gain a spurious trailing code byte.
            if self.code == 0xFF {
                self.close_block();
            }
            if b == 0 {
                self.close_block();
            } else {
                match self.out.get_mut(self.len) {
                    Some(o) => *o = b,
                    None => self.overflow = true,
                }
                self.len += 1;
                self.code += 1;
            }
        }
    }

    /// Finish with the 0x00 delimiter. `None` if the buffer was too small.
    pub fn finish(self) -> Option<usize> {
        if self.overflow || self.len >= self.out.len() {
            return None;
        }
        self.out[self.code_at] = self.code;
        self.out[self.len] = 0;
        Some(self.len + 1)
    }
}

/// Decode in place, delimiter excluded. Returns the decoded length.
pub fn decode_in_place(buf: &mut [u8]) -> Option<usize> {
    let (mut r, mut w) = (0, 0);
    while r < buf.len() {
        let code = buf[r] as usize;
        if code == 0 || r + code > buf.len() {
            return None;
        }
        buf.copy_within(r + 1..r + code, w);
        w += code - 1;
        r += code;
        if code != 0xFF && r < buf.len() {
            buf[w] = 0;
            w += 1;
        }
    }
    Some(w)
}

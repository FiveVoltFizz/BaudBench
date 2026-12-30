//! What the probe has to say about itself. A panic is kept in memory that
//! survives a restart, and told to the next host that connects.

use bbench_core_proto::{CaptureCore, FrameSink, Full, protocol::*};
use core::fmt::Write;
use esp_hal::ram;

const LEN: usize = 160;
const TAG: u32 = 0xB0A2_D1ED;

/// `[tag, length, text…]`, in words because RTC memory is written that way.
#[ram(unstable(rtc_fast, persistent))]
static mut KEPT: [u32; 2 + LEN / 4] = [0; 2 + LEN / 4];

struct Text {
    b: [u8; LEN],
    n: usize,
}
impl Write for Text {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for &b in s.as_bytes() {
            if let Some(d) = self.b.get_mut(self.n) {
                *d = b;
                self.n += 1;
            }
        }
        Ok(())
    }
}

/// Called with nothing else running that matters: the probe restarts right after.
pub fn keep(what: &dyn core::fmt::Display) {
    let mut t = Text { b: [0; LEN], n: 0 };
    let _ = write!(t, "{what}");
    let mut w = [0; 2 + LEN / 4];
    (w[0], w[1]) = (TAG, t.n as u32);
    for (d, s) in w[2..].iter_mut().zip(t.b.as_chunks::<4>().0) {
        *d = u32::from_le_bytes(*s);
    }
    // SAFETY: only this and `Note::new` touch it, and the latter runs once at boot.
    unsafe { (&raw mut KEPT).write_volatile(w) }
}

pub struct Note {
    b: [u8; LEN],
    n: usize,
}
impl Note {
    pub fn new() -> Self {
        // SAFETY: as above. Any bit pattern is a valid array.
        let w = unsafe {
            let w = (&raw const KEPT).read_volatile();
            (&raw mut KEPT).write_volatile([0; 2 + LEN / 4]);
            w
        };
        let mut b = [0; LEN];
        for (d, s) in b.as_chunks_mut::<4>().0.iter_mut().zip(&w[2..]) {
            *d = s.to_le_bytes();
        }
        Self { b, n: if w[0] == TAG { (w[1] as usize).min(LEN) } else { 0 } }
    }
}
impl CaptureCore for Note {
    fn describe(&self, _: &mut ManifestWriter<'_>) {}
    fn poll(&mut self, now: u64, out: &mut dyn FrameSink) -> Result<(), Full> {
        if self.n > 0 {
            const ERROR: u8 = 1;
            out.emit(FrameType::Log, 0, 0, now, &[&[ERROR], b"restarted after: ", &self.b[..self.n]])?;
            self.n = 0;
        }
        Ok(())
    }
}

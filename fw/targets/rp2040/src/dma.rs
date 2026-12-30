//! Gapless capture with two chained DMA channels.
//!
//! Each channel fills its own block, then triggers the other. The write address
//! wraps on the block's size, so the hardware re-arms itself and software only
//! has to read a block before the pair comes round again, one block later.

use core::cell::UnsafeCell;
use embassy_rp::pac::{
    self,
    dma::vals::{DataSize, TreqSel},
};
use embassy_time::Instant;

/// Alignment equals size, which the address wrap requires.
#[repr(C, align(1024))]
struct Block(UnsafeCell<[u32; WORDS]>);
pub const WORDS: usize = 256;

pub struct Buffers([Block; 2]);
// SAFETY: only the DMA writes, and `take` reads a block the DMA has left.
unsafe impl Sync for Buffers {}
impl Buffers {
    pub const fn new() -> Self {
        Self([const { Block(UnsafeCell::new([0; WORDS])) }; 2])
    }
}

pub enum Taken<'a> {
    Block(&'a [u32; WORDS]),
    /// This many blocks were overwritten before anyone read them.
    Missed(u64),
}

pub struct PingPong {
    buffers: &'static Buffers,
    channels: [u8; 2],
    start: u64,
    block_us: u64,
    /// Blocks taken or missed so far.
    index: u64,
}

impl PingPong {
    /// Arm both channels. The peripheral must be started right after, and `begin`
    /// called with the time it was.
    pub fn new(buffers: &'static Buffers, channels: [u8; 2], from: *const u32, size: DataSize, treq: TreqSel, block_us: u64) -> Self {
        let bytes = match size {
            DataSize::SIZE_WORD => 4,
            DataSize::SIZE_HALFWORD => 2,
            _ => 1,
        };
        let count = (WORDS * 4 / bytes) as u32;
        // The second channel first: triggering the first one starts everything.
        for i in [1, 0] {
            let ch = pac::DMA.ch(channels[i] as usize);
            ch.read_addr().write_value(from as u32);
            ch.write_addr().write_value(buffers.0[i].0.get() as u32);
            #[cfg(feature = "rp2040")]
            ch.trans_count().write(|w| *w = count);
            #[cfg(feature = "rp2350")]
            ch.trans_count().write(|w| {
                w.set_mode(0.into());
                w.set_count(count);
            });
            let mut c = pac::dma::regs::CtrlTrig(0);
            c.set_treq_sel(treq);
            c.set_data_size(size);
            c.set_incr_write(true);
            c.set_ring_sel(true);
            c.set_ring_size((WORDS * 4).trailing_zeros() as u8);
            c.set_chain_to(channels[1 - i]);
            c.set_high_priority(true);
            c.set_en(true);
            if i == 1 {
                ch.al1_ctrl().write_value(c.0);
            } else {
                ch.ctrl_trig().write_value(c);
            }
            pac::DMA.inte(1).modify(|w| *w |= 1 << channels[i]);
        }
        Self { buffers, channels, start: 0, block_us, index: 0 }
    }

    pub fn begin(&mut self, start: u64) {
        self.start = start;
    }

    /// Time of the first sample of the next block.
    pub fn next_start(&self) -> u64 {
        self.start + self.index * self.block_us
    }

    /// Call from the DMA interrupt until it returns `None`.
    pub fn take(&mut self) -> Option<Taken<'_>> {
        let i = (self.index & 1) as usize;
        let mask = 1 << self.channels[i];
        if pac::DMA.ints(1).read() & mask == 0 {
            return None;
        }
        pac::DMA.ints(1).write_value(mask);
        let now = Instant::now().as_ticks();
        let due = self.next_start() + self.block_us;
        if now + 2 < due {
            return None; // Left over from a lap that was already given up on.
        }
        if now > due + self.block_us / 2 {
            // The DMA is on its way back into this block, so its content is not
            // trustworthy. Rejoin at the block being written now.
            let current = (now - self.start) / self.block_us;
            let missed = current - self.index;
            self.index = current;
            return Some(Taken::Missed(missed));
        }
        self.index += 1;
        // SAFETY: the DMA left this block and is at least half a block away from
        // returning; both checked against the clock above.
        Some(Taken::Block(unsafe { &*self.buffers.0[i].0.get() }))
    }
}

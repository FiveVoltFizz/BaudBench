//! Interrupt side of the probe: timestamps are taken here, frames are built in
//! the main loop. Priorities are UART, then DMA, then everything else.

use crate::board;
use crate::dma::{Buffers, PingPong, Taken, WORDS};
use bbench_core_adc::{AdcConsumer, AdcProducer, AdcRing};
use bbench_core_gpio::{EdgeConsumer, EdgeProducer, EdgeRing, PackedSampler};
use bbench_core_proto::protocol::uart_flags;
use bbench_core_uart::{UartConsumer, UartProducer, UartRing};
use core::cell::UnsafeCell;
use embassy_rp::interrupt;
use embassy_rp::interrupt::{InterruptExt, Priority};
use embassy_rp::pac::{
    self,
    dma::vals::{DataSize, TreqSel},
};
use embassy_time::Instant;
use portable_atomic::{AtomicU32, Ordering::Relaxed};
use static_cell::ConstStaticCell;

pub const CLOCK_HZ: u32 = 1_000_000;
/// The PIO samples all eight lines once per clock tick.
pub const SAMPLE_US: u32 = 1;
/// Conversions per block: two 16-bit results per word.
pub const ADC_BLOCK: usize = WORDS * 2;
/// 20 kS/s shared by the analog inputs.
pub const CONVERSION_US: u32 = CLOCK_HZ / (board::ANALOG_HZ * board::ANALOG.len() as u32);

pub fn now() -> u64 {
    Instant::now().as_ticks()
}

/// State owned by one interrupt handler, installed before it is enabled.
struct Handler<T>(UnsafeCell<Option<T>>);
// SAFETY: written once by `install` while the interrupt is off, then only
// touched by that interrupt, which cannot pre-empt itself.
unsafe impl<T> Sync for Handler<T> {}
impl<T> Handler<T> {
    const fn new() -> Self {
        Self(UnsafeCell::new(None))
    }
    /// # Safety
    /// The interrupt using this handler must be disabled.
    unsafe fn install(&self, t: T) {
        unsafe { *self.0.get() = Some(t) }
    }
    /// # Safety
    /// Only from the owning interrupt.
    #[allow(clippy::mut_from_ref)]
    unsafe fn get(&self) -> Option<&mut T> {
        unsafe { (*self.0.get()).as_mut() }
    }
}

// ---- UART ----

struct Port {
    regs: pac::uart::Uart,
    tx: UartProducer<'static>,
    /// Ten bit times, in ticks.
    char_ticks: &'static AtomicU32,
}
static PORTS: [Handler<Port>; 2] = [const { Handler::new() }; 2];
static CHAR_TICKS: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];
static UART_RINGS: [ConstStaticCell<UartRing<64>>; 2] = [const { ConstStaticCell::new(UartRing::new()) }; 2];

fn regs(i: usize) -> pac::uart::Uart {
    [pac::UART0, pac::UART1][i]
}

/// Start receiving on a UART whose pins and line format are already set up.
pub fn start_uart(i: usize, baud: u32) -> UartConsumer<'static> {
    let (tx, rx) = UART_RINGS[i].take().split();
    // SAFETY: the interrupt is enabled below, after this.
    unsafe { PORTS[i].install(Port { regs: regs(i), tx, char_ticks: &CHAR_TICKS[i] }) };
    set_baud(i, baud);
    let r = regs(i);
    r.uartifls().modify(|w| w.set_rxiflsel(0b010)); // Half full: 16 bytes of slack.
    r.uartimsc().write(|w| {
        w.set_rxim(true);
        w.set_rtim(true);
    });
    let irq = [interrupt::UART0_IRQ, interrupt::UART1_IRQ][i];
    irq.set_priority(Priority::P1);
    // SAFETY: the handler below is ready.
    unsafe { irq.enable() };
    rx
}

pub fn set_baud(i: usize, baud: u32) {
    let r = regs(i);
    let baud = baud.clamp(300, embassy_rp::clocks::clk_peri_freq() / 16);
    let div = (embassy_rp::clocks::clk_peri_freq() as u64 * 8 / baud as u64) as u32;
    cortex_m::interrupt::free(|_| {
        r.uartibrd().write(|w| w.set_baud_divint((div >> 7) as u16));
        r.uartfbrd().write(|w| w.set_baud_divfrac(((div & 0x7f).div_ceil(2)).min(63) as u8));
        r.uartlcr_h().modify(|_| {}); // Latches the divisors.
        CHAR_TICKS[i].store((10 * CLOCK_HZ).div_ceil(baud), Relaxed);
    });
}

fn on_uart(i: usize) {
    let t = now();
    // SAFETY: called from this port's interrupt only.
    let Some(p) = (unsafe { PORTS[i].get() }) else { return };
    let mis = p.regs.uartmis().read();
    let char_ticks = p.char_ticks.load(Relaxed);
    // The timeout fires after 32 silent bit times; the last byte ended before them.
    let quiet = mis.rtmis() && !mis.rxmis();
    let end = if quiet { t - (char_ticks as u64 * 32 / 10).min(t) } else { t };
    let (mut buf, mut n, mut flags) = ([0u8; 32], 0, 0);
    while n < buf.len() && !p.regs.uartfr().read().rxfe() {
        let d = p.regs.uartdr().read();
        for (on, bit) in [
            (d.fe() && !d.be(), uart_flags::FRAMING),
            (d.pe(), uart_flags::PARITY),
            (d.be(), uart_flags::BREAK),
            (d.oe(), uart_flags::OVERRUN),
        ] {
            flags |= if on { bit } else { 0 };
        }
        if d.oe() {
            p.tx.add_lost(1); // At least one. The hardware does not count them.
        }
        buf[n] = d.data();
        n += 1;
    }
    p.regs.uarticr().write(|w| {
        w.set_rtic(true);
        w.set_rxic(true);
    });
    p.tx.push(&buf[..n], end, char_ticks, flags);
}

#[interrupt]
fn UART0_IRQ() {
    on_uart(0);
}
#[interrupt]
fn UART1_IRQ() {
    on_uart(1);
}

// ---- Logic and analog ----

struct Logic {
    blocks: PingPong,
    sampler: PackedSampler,
    tx: EdgeProducer<'static>,
}
struct Analog {
    blocks: PingPong,
    tx: AdcProducer<'static, ADC_BLOCK>,
}
static LOGIC: Handler<Logic> = Handler::new();
static ANALOG: Handler<Analog> = Handler::new();
static LOGIC_BUFFERS: Buffers = Buffers::new();
static ANALOG_BUFFERS: Buffers = Buffers::new();
static EDGES: ConstStaticCell<EdgeRing<1024>> = ConstStaticCell::new(EdgeRing::new());
static SAMPLES: ConstStaticCell<AdcRing<ADC_BLOCK, 8>> = ConstStaticCell::new(AdcRing::new());

/// Longest time from an edge to its appearance in the ring.
pub const EDGE_LATENCY: u64 = 2 * (WORDS * 4) as u64 * SAMPLE_US as u64;

/// `run` starts the state machine, whose FIFO is `fifo`.
pub fn start_logic(channels: [u8; 2], fifo: *const u32, treq: TreqSel, run: impl FnOnce()) -> EdgeConsumer<'static> {
    let (tx, rx) = EDGES.take().split();
    let mut blocks = PingPong::new(&LOGIC_BUFFERS, channels, fifo, DataSize::SIZE_WORD, treq, (WORDS * 4) as u64 * SAMPLE_US as u64);
    let t = now();
    run();
    blocks.begin(t);
    // SAFETY: DMA_IRQ_1 is enabled later, by `enable_dma`.
    unsafe { LOGIC.install(Logic { blocks, sampler: PackedSampler::new(t, SAMPLE_US << 8), tx }) };
    rx
}

/// The ADC must be powered and its pads configured.
pub fn start_analog(channels: [u8; 2]) -> AdcConsumer<'static, ADC_BLOCK> {
    let (tx, rx) = SAMPLES.take().split();
    let adc = pac::ADC;
    adc.fcs().write(|w| {
        w.set_en(true);
        w.set_dreq_en(true);
        w.set_thresh(1);
    });
    adc.div().write(|w| w.set_int((48 * CONVERSION_US - 1) as u16));
    let mut blocks = PingPong::new(
        &ANALOG_BUFFERS,
        channels,
        adc.fifo().as_ptr() as *const u32,
        DataSize::SIZE_HALFWORD,
        TreqSel::ADC,
        ADC_BLOCK as u64 * CONVERSION_US as u64,
    );
    let t = now();
    adc.cs().modify(|w| {
        w.set_ainsel(0);
        w.set_rrobin((1 << board::ANALOG.len()) - 1);
        w.set_start_many(true);
    });
    blocks.begin(t);
    // SAFETY: as above.
    unsafe { ANALOG.install(Analog { blocks, tx }) };
    rx
}

pub fn enable_dma() {
    interrupt::DMA_IRQ_1.set_priority(Priority::P2);
    // SAFETY: both handlers are installed.
    unsafe { interrupt::DMA_IRQ_1.enable() };
}

#[interrupt]
fn DMA_IRQ_1() {
    // SAFETY: only this interrupt uses the two handlers.
    unsafe {
        if let Some(l) = LOGIC.get() {
            while let Some(b) = l.blocks.take() {
                match b {
                    Taken::Block(words) => l.sampler.scan(words, |t, s| l.tx.push(t, s)),
                    Taken::Missed(n) => {
                        l.sampler.skip(n * (WORDS * 4) as u64);
                        l.tx.add_lost(1);
                    }
                }
            }
        }
        if let Some(r) = ANALOG.get() {
            loop {
                let start = r.blocks.next_start();
                match r.blocks.take() {
                    Some(Taken::Block(words)) => {
                        let mut samples = [0u16; ADC_BLOCK];
                        for (pair, w) in samples.chunks_exact_mut(2).zip(words) {
                            // Bit 15 is the FIFO's error flag.
                            pair[0] = *w as u16 & 0x0fff;
                            pair[1] = (*w >> 16) as u16 & 0x0fff;
                        }
                        r.tx.push(start, samples);
                    }
                    Some(Taken::Missed(n)) => r.tx.add_lost(n as u32 * ADC_BLOCK as u32),
                    None => break,
                }
            }
        }
    }
}

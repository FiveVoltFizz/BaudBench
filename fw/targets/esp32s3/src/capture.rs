//! Where timestamps are taken.
//!
//! The second core does nothing but watch the logic lines, with no interrupts
//! and no scheduler, so Wi-Fi cannot delay an edge. UARTs and the converter are
//! served by interrupts on the first core.

use crate::board;
use bbench_core_adc::{AdcConsumer, AdcProducer, AdcRing};
use bbench_core_gpio::{EdgeConsumer, EdgeProducer, EdgeRing};
use bbench_core_proto::protocol::uart_flags;
use bbench_core_uart::{UartConsumer, UartProducer, UartRing};
use core::cell::RefCell;
use critical_section::Mutex;
use esp_hal::Blocking;
use esp_hal::analog::adc::{Adc, AdcCalCurve, AdcConfig, AdcPin, Attenuation};
use esp_hal::gpio::interconnect::PeripheralInput;
use esp_hal::peripherals::{ADC1, CPU_CTRL, GPIO, GPIO1, GPIO2, GPIO4, GPIO5};
use esp_hal::system::{CpuControl, Stack};
use esp_hal::time::Duration;
use esp_hal::timer::PeriodicTimer;
use esp_hal::timer::systimer::{SystemTimer, Unit};
use esp_hal::uart::{Config, Instance, RxConfig, RxError, Uart, UartInterrupt};
use esp_hal::{handler, ram};
use static_cell::ConstStaticCell;

/// The system timer runs from the crystal and is shared by both cores.
pub const CLOCK_HZ: u32 = 16_000_000;

#[inline(always)]
pub fn now() -> u64 {
    SystemTimer::unit_value(Unit::Unit0)
}

type Shared<T> = Mutex<RefCell<Option<T>>>;

// ---- Logic ----

static STACK: ConstStaticCell<Stack<4096>> = ConstStaticCell::new(Stack::new());
static EDGES: ConstStaticCell<EdgeRing<2048>> = ConstStaticCell::new(EdgeRing::new());
/// Longest time from an edge to its appearance in the ring.
pub const EDGE_LATENCY: u64 = CLOCK_HZ as u64 / 20_000;

/// The pins must already be inputs.
pub fn start_logic(cpu: CPU_CTRL<'static>) -> EdgeConsumer<'static> {
    let (tx, rx) = EDGES.take().split();
    let guard = CpuControl::new(cpu).start_app_core(STACK.take(), move || watch(tx));
    // Dropping the guard would park the core.
    core::mem::forget(guard.ok());
    rx
}

/// In RAM, so a flash cache miss cannot open a blind spot.
#[ram]
fn watch(mut tx: EdgeProducer<'static>) {
    let port = GPIO::regs();
    let mask = (1u32 << board::LINES.len()) - 1;
    let mut last = None;
    loop {
        let state = (port.in_().read().bits() >> board::FIRST_LINE) & mask;
        if last != Some(state) {
            tx.push(now(), state);
            last = Some(state);
        }
    }
}

// ---- UART ----

struct Port {
    uart: Uart<'static, Blocking>,
    tx: UartProducer<'static>,
    baud: u32,
}
static PORTS: [Shared<Port>; 2] = [const { Mutex::new(RefCell::new(None)) }; 2];
static UART_RINGS: [ConstStaticCell<UartRing<64>>; 2] = [const { ConstStaticCell::new(UartRing::new()) }; 2];
/// Silent characters before the hardware hands over a partly filled FIFO.
const TIMEOUT_CHARS: u8 = 3;

fn config(baud: u32) -> Config {
    // Bytes with framing errors are kept: garbage at the wrong rate is a clue.
    let rx = RxConfig::default().with_fifo_full_threshold(16).with_timeout(TIMEOUT_CHARS).with_discard_erroneous_bytes(false);
    Config::default().with_baudrate(baud).with_rx(rx)
}

pub fn start_uart(i: usize, uart: impl Instance + 'static, rx_pin: impl PeripheralInput<'static>) -> UartConsumer<'static> {
    let (tx, rx) = UART_RINGS[i].take().split();
    let mut uart = Uart::new(uart, config(board::BAUD)).expect("default baud rate is valid").with_rx(rx_pin);
    uart.set_interrupt_handler(if i == 0 { uart_a } else { uart_b });
    critical_section::with(|cs| {
        uart.listen(UartInterrupt::RxFifoFull | UartInterrupt::RxTimeout);
        PORTS[i].borrow_ref_mut(cs).replace(Port { uart, tx, baud: board::BAUD });
    });
    rx
}

pub fn set_baud(i: usize, baud: u32) {
    critical_section::with(|cs| {
        if let Some(p) = PORTS[i].borrow_ref_mut(cs).as_mut()
            && p.uart.apply_config(&config(baud)).is_ok()
        {
            p.baud = baud;
            p.uart.listen(UartInterrupt::RxFifoFull | UartInterrupt::RxTimeout);
        }
    });
}

#[ram]
fn on_uart(i: usize) {
    let t = now();
    critical_section::with(|cs| {
        let mut port = PORTS[i].borrow_ref_mut(cs);
        let Some(p) = port.as_mut() else { return };
        let why = p.uart.interrupts();
        let char_ticks = 10 * CLOCK_HZ / p.baud.max(1);
        // After a timeout the last byte ended that much earlier.
        let quiet = !why.contains(UartInterrupt::RxFifoFull);
        let end = if quiet { t.saturating_sub(TIMEOUT_CHARS as u64 * char_ticks as u64) } else { t };
        let (mut buf, mut flags) = ([0u8; 128], 0);
        // An error is reported once, instead of data; the bytes come with the next read.
        for _ in 0..4 {
            match p.uart.read_buffered(&mut buf) {
                Ok(n) => {
                    p.tx.push(&buf[..n], end, char_ticks, flags);
                    break;
                }
                Err(RxError::FifoOverflowed) => {
                    flags |= uart_flags::OVERRUN;
                    p.tx.add_lost(128); // The driver empties the whole FIFO.
                }
                Err(RxError::ParityMismatch) => flags |= uart_flags::PARITY,
                Err(_) => flags |= uart_flags::FRAMING,
            }
        }
        p.uart.clear_interrupts(why);
    });
}
#[handler]
fn uart_a() {
    on_uart(0);
}
#[handler]
fn uart_b() {
    on_uart(1);
}

// ---- Rails ----

const CH: usize = board::RAILS.len();
/// 32 readings per rail.
pub const ADC_BLOCK: usize = 32 * CH;
const CONVERSION_HZ: u32 = board::RAIL_HZ * CH as u32;
pub const CONVERSION_Q8: u32 = ((CLOCK_HZ as u64 * 256) / CONVERSION_HZ as u64) as u32;

type Cal = AdcCalCurve<ADC1<'static>>;
type Pin<P> = AdcPin<P, ADC1<'static>, Cal>;
struct Rails {
    timer: PeriodicTimer<'static, Blocking>,
    adc: Adc<'static, ADC1<'static>, Blocking>,
    pins: (Pin<GPIO1<'static>>, Pin<GPIO2<'static>>, Pin<GPIO4<'static>>, Pin<GPIO5<'static>>),
    tx: AdcProducer<'static, ADC_BLOCK>,
    block: [u16; ADC_BLOCK],
    /// When the first conversion of the block started.
    start: u64,
    filled: usize,
    started: bool,
}
impl Rails {
    /// Start a conversion on rail `i`, or fetch it if one is running.
    fn convert(&mut self, i: usize) -> nb::Result<u16, ()> {
        match i {
            0 => self.adc.read_oneshot(&mut self.pins.0),
            1 => self.adc.read_oneshot(&mut self.pins.1),
            2 => self.adc.read_oneshot(&mut self.pins.2),
            _ => self.adc.read_oneshot(&mut self.pins.3),
        }
    }
}
static RAILS: Shared<Rails> = Mutex::new(RefCell::new(None));
static SAMPLES: ConstStaticCell<AdcRing<ADC_BLOCK, 16>> = ConstStaticCell::new(AdcRing::new());

pub fn start_rails(
    adc: ADC1<'static>,
    pins: (GPIO1<'static>, GPIO2<'static>, GPIO4<'static>, GPIO5<'static>),
    mut timer: PeriodicTimer<'static, Blocking>,
) -> AdcConsumer<'static, ADC_BLOCK> {
    let (tx, rx) = SAMPLES.take().split();
    let mut c = AdcConfig::new();
    let a = Attenuation::_11dB;
    let pins = (
        c.enable_pin_with_cal::<_, Cal>(pins.0, a),
        c.enable_pin_with_cal::<_, Cal>(pins.1, a),
        c.enable_pin_with_cal::<_, Cal>(pins.2, a),
        c.enable_pin_with_cal::<_, Cal>(pins.3, a),
    );
    timer.set_interrupt_handler(on_convert);
    critical_section::with(|cs| {
        timer.listen();
        timer.start(Duration::from_micros(1_000_000 / CONVERSION_HZ as u64)).expect("conversion period fits the timer");
        let adc = Adc::new(adc, c);
        RAILS.borrow_ref_mut(cs).replace(Rails { timer, adc, pins, tx, block: [0; ADC_BLOCK], start: 0, filled: 0, started: false });
    });
    rx
}

/// Each tick fetches the conversion started by the previous one, then starts the
/// next. A conversion takes about a fifth of the period.
#[handler]
#[ram]
fn on_convert() {
    critical_section::with(|cs| {
        let mut rails = RAILS.borrow_ref_mut(cs);
        let Some(r) = rails.as_mut() else { return };
        r.timer.clear_interrupt();
        if r.started {
            let Ok(mv) = r.convert(r.filled % CH) else { return };
            r.block[r.filled] = mv.min(4095);
            r.filled += 1;
            if r.filled == ADC_BLOCK {
                r.tx.push(r.start, r.block);
                r.filled = 0;
            }
        }
        if r.filled == 0 {
            r.start = now();
        }
        let _ = r.convert(r.filled % CH);
        r.started = true;
    });
}

//! BaudBench probe for RP2040 and RP2350: two UART receivers, eight logic
//! lines at 1 MS/s and four analog inputs at 5 kS/s each, streamed over USB-CDC.
//! Pins and names live in `board.rs`.
#![no_std]
#![no_main]

mod board;
mod capture;
mod dma;

use bbench_core_adc::AdcCore;
use bbench_core_gpio::GpioCore;
use bbench_core_proto::{Bench, HostCommand, TxBuffer, protocol::DeviceInfo};
use bbench_core_uart::UartCore;
use capture::{CLOCK_HZ, CONVERSION_US, EDGE_LATENCY, now};
use core::cell::RefCell;
use core::panic::PanicInfo;
use embassy_executor::Spawner;
use embassy_rp::adc::{self, Adc};
use embassy_rp::clocks::{RoscRng, clk_sys_freq};
use embassy_rp::gpio::Pull;
use embassy_rp::peripherals::{PIO0, USB};
use embassy_rp::pio::{self, Pio, ShiftConfig, ShiftDirection};
use embassy_rp::uart::{self, UartRx};
use embassy_rp::{bind_interrupts, usb};
use embassy_usb::class::cdc_acm::{CdcAcmClass, State};
use embassy_usb::{Builder, Config};
use static_cell::{ConstStaticCell, StaticCell};

bind_interrupts!(struct Irqs {
    PIO0_IRQ_0 => pio::InterruptHandler<PIO0>;
    USBCTRL_IRQ => usb::InterruptHandler<USB>;
});

/// Streams 0 and 1 are the UARTs.
const LOGIC: u8 = 2;
const ANALOG: u8 = 3;

/// A probe that stops is worse than one that reboots: the host sees a new boot id.
#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    cortex_m::peripheral::SCB::sys_reset()
}

#[embassy_executor::main]
async fn main(_spawner: Spawner) {
    let p = embassy_rp::init(Default::default());

    #[cfg(feature = "rp2040")]
    let uid = {
        let mut uid = [0u8; 8];
        let mut flash = embassy_rp::flash::Flash::<_, embassy_rp::flash::Blocking, { 2 * 1024 * 1024 }>::new_blocking(p.FLASH);
        let _ = flash.blocking_unique_id(&mut uid);
        uid
    };
    #[cfg(feature = "rp2350")]
    let uid = embassy_rp::otp::get_chipid().unwrap_or(0).to_be_bytes();

    let mut config = uart::Config::default();
    config.baudrate = board::BAUD;
    let _uart0 = UartRx::new_blocking(p.UART0, p.PIN_1, config);
    let _uart1 = UartRx::new_blocking(p.UART1, p.PIN_5, config);
    let uarts = [0, 1].map(|i| UartCore::new(i as u8, board::UART_NAMES[i], board::BAUD, CLOCK_HZ, capture::start_uart(i, board::BAUD)));

    let _adc = Adc::new_blocking(p.ADC, adc::Config::default());
    let _analog = [
        adc::Channel::new_pin(p.PIN_26, Pull::None),
        adc::Channel::new_pin(p.PIN_27, Pull::None),
        adc::Channel::new_pin(p.PIN_28, Pull::None),
        adc::Channel::new_pin(p.PIN_29, Pull::None),
    ];
    let analog = AdcCore::new(ANALOG, 12, board::ANALOG, CONVERSION_US << 8, capture::start_analog([2, 3]));

    let Pio { mut common, mut sm0, .. } = Pio::new(p.PIO0, Irqs);
    let mut pins = [
        common.make_pio_pin(p.PIN_6),
        common.make_pio_pin(p.PIN_7),
        common.make_pio_pin(p.PIN_8),
        common.make_pio_pin(p.PIN_9),
        common.make_pio_pin(p.PIN_10),
        common.make_pio_pin(p.PIN_11),
        common.make_pio_pin(p.PIN_12),
        common.make_pio_pin(p.PIN_13),
    ];
    pins.iter_mut().for_each(|p| p.set_pull(board::LINE_PULL));
    let program = pio::program::pio_asm!(".wrap_target", "in pins, 8", ".wrap");
    let mut c = pio::Config::default();
    c.use_program(&common.load_program(&program.program), &[]);
    c.set_in_pins(&pins.each_ref());
    // Shifting right puts the oldest sample in the low byte.
    c.shift_in = ShiftConfig { auto_fill: true, threshold: 32, direction: ShiftDirection::Right };
    c.fifo_join = pio::FifoJoin::RxOnly;
    c.clock_divider = ((clk_sys_freq() / (CLOCK_HZ / capture::SAMPLE_US)) as u16).into();
    sm0.set_config(&c);
    let (fifo, treq) = (sm0.rx_fifo_ptr(), sm0.rx_treq());
    let edges = capture::start_logic([0, 1], fifo, treq, || sm0.set_enable(true));
    let mut logic = GpioCore::new(LOGIC, "logic", board::LINES, CLOCK_HZ, board::MIN_PULSE_US, edges);
    logic.latency_ticks = EDGE_LATENCY;
    capture::enable_dma();

    let info = DeviceInfo {
        flags: 0,
        tick_hz: CLOCK_HZ,
        boot_id: RoscRng.next_u32(),
        uid,
        name: board::NAME,
        firmware: concat!("bbench-fw-rp2040 ", env!("CARGO_PKG_VERSION")),
    };
    let bench = RefCell::new(Bench::new(info, (uarts, logic, analog)));

    static SERIAL: StaticCell<[u8; 16]> = StaticCell::new();
    let serial = SERIAL.init_with(|| {
        let mut s = [0; 16];
        for (i, c) in s.iter_mut().enumerate() {
            *c = b"0123456789ABCDEF"[(uid[i / 2] >> (4 * (1 - i % 2)) & 15) as usize];
        }
        s
    });
    // pid.codes test id: request your own before selling hardware.
    let mut config = Config::new(0x1209, 0x0001);
    config.manufacturer = Some("BaudBench");
    config.product = Some(board::NAME);
    config.serial_number = core::str::from_utf8(serial).ok();
    config.max_power = 100;
    static DESCRIPTORS: ConstStaticCell<([u8; 256], [u8; 256], [u8; 64])> = ConstStaticCell::new(([0; 256], [0; 256], [0; 64]));
    static CDC: StaticCell<State> = StaticCell::new();
    static TX: ConstStaticCell<TxBuffer<8192>> = ConstStaticCell::new(TxBuffer::new());
    let (cfg, bos, control) = DESCRIPTORS.take();
    let mut builder = Builder::new(usb::Driver::new(p.USB, Irqs), config, cfg, bos, &mut [], control);
    let (sender, receiver) = CdcAcmClass::new(&mut builder, CDC.init(State::new()), 64).split();
    let mut device = builder.build();

    let hw = |c: HostCommand<'_>| {
        if let HostCommand::SetBaud { channel, baud } = c
            && channel < LOGIC
        {
            capture::set_baud(channel as usize, baud);
        }
    };
    let serve = bbench_net_usb::serve(&bench, TX.take(), sender, receiver, embassy_time::Delay, now, hw);
    embassy_futures::join::join(device.run(), serve).await;
}

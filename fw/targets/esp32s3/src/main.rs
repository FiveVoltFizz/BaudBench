//! BaudBench probe for the ESP32-S3: two UART receivers, eight logic lines
//! watched by a dedicated core and four rails at 2 kS/s each. Streams over the
//! chip's built-in USB port, or over TCP with the `wifi` feature.
#![no_std]
#![no_main]

mod board;
mod capture;
#[cfg(feature = "wifi")]
mod wifi;

use capture::{CLOCK_HZ, CONVERSION_Q8, EDGE_LATENCY};
use bbench_core_adc::AdcCore;
use bbench_core_gpio::GpioCore;
use bbench_core_proto::{Bench, HostCommand, TxBuffer, protocol::DeviceInfo};
use bbench_core_uart::UartCore;
use core::cell::RefCell;
use embassy_executor::Spawner;
use esp_hal::clock::CpuClock;
use esp_hal::gpio::{AnyPin, Input, InputConfig, Pull};
use esp_hal::rng::Rng;
use esp_hal::timer::PeriodicTimer;
use esp_hal::timer::timg::TimerGroup;
use static_cell::ConstStaticCell;

esp_bootloader_esp_idf::esp_app_desc!();

/// Streams 0 and 1 are the UARTs.
const LOGIC: u8 = 2;
const RAILS: u8 = 3;

/// A probe that stops is worse than one that reboots: the host sees a new boot id.
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    esp_hal::system::software_reset()
}

#[esp_rtos::main]
async fn main(_spawner: Spawner) {
    let p = esp_hal::init(esp_hal::Config::default().with_cpu_clock(CpuClock::max()));
    #[cfg(feature = "wifi")]
    esp_alloc::heap_allocator!(size: 96 * 1024);
    let timers = TimerGroup::new(p.TIMG0);
    esp_rtos::start(timers.timer0, p.FROM_CPU_INTR0);

    let uarts = [
        UartCore::new(0, board::UART_NAMES[0], board::BAUD, CLOCK_HZ, capture::start_uart(0, p.UART1, p.GPIO17)),
        UartCore::new(1, board::UART_NAMES[1], board::BAUD, CLOCK_HZ, capture::start_uart(1, p.UART2, p.GPIO18)),
    ];

    // Pull-downs keep unconnected lines quiet.
    let lines: [AnyPin<'static>; 8] = [
        p.GPIO6.into(),
        p.GPIO7.into(),
        p.GPIO8.into(),
        p.GPIO9.into(),
        p.GPIO10.into(),
        p.GPIO11.into(),
        p.GPIO12.into(),
        p.GPIO13.into(),
    ];
    let _lines = lines.map(|l| Input::new(l, InputConfig::default().with_pull(Pull::Down)));
    let mut logic = GpioCore::new(
        LOGIC,
        "logic",
        board::LINES,
        CLOCK_HZ,
        board::MIN_PULSE_US * (CLOCK_HZ / 1_000_000),
        capture::start_logic(p.CPU_CTRL),
    );
    logic.latency_ticks = EDGE_LATENCY;

    let convert = PeriodicTimer::new(TimerGroup::new(p.TIMG1).timer0);
    let samples = capture::start_rails(p.ADC1, (p.GPIO1, p.GPIO2, p.GPIO4, p.GPIO5), convert);
    let rails = AdcCore::new(RAILS, 12, board::RAILS, CONVERSION_Q8, samples);

    let mut uid = [0u8; 8];
    uid[..6].copy_from_slice(esp_hal::efuse::base_mac_address().as_bytes());
    let info = DeviceInfo {
        flags: 0,
        tick_hz: CLOCK_HZ,
        boot_id: Rng::new().random(),
        uid,
        name: board::NAME,
        firmware: concat!("bbench-fw-esp32s3 ", env!("CARGO_PKG_VERSION")),
    };
    let bench = RefCell::new(Bench::new(info, (uarts, logic, rails)));
    let hw = |c: HostCommand<'_>| {
        if let HostCommand::SetBaud { channel, baud } = c
            && channel < LOGIC
        {
            capture::set_baud(channel as usize, baud);
        }
    };
    static TX: ConstStaticCell<TxBuffer<8192>> = ConstStaticCell::new(TxBuffer::new());
    let tx = TX.take();

    #[cfg(feature = "wifi")]
    wifi::serve(p.WIFI, &bench, tx, hw).await;
    #[cfg(not(feature = "wifi"))]
    {
        // The built-in USB serial port is a byte stream, so it takes the same pump
        // as a socket. Writes wait while no host is reading.
        let (mut rx, mut port) = esp_hal::usb::usb_serial_jtag::UsbSerialJtag::new(p.USB_DEVICE).into_async().split();
        loop {
            bbench_net_tcp::serve(&bench, tx, &mut rx, &mut port, embassy_time::Delay, capture::now, hw).await;
        }
    }
}

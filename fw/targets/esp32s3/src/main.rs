//! BaudBench probe for the ESP32-S3: two UART receivers, eight logic lines
//! watched by a dedicated core and four rails at 2 kS/s each. Streams over the
//! chip's built-in USB port, and over TCP once it has been told a network:
//!
//! bbench wifi /dev/cu.usbmodem101 "my network"
#![no_std]
#![no_main]

mod board;
mod capture;
mod note;
mod storage;
mod wifi;

use storage::Settings;

use bbench_core_adc::AdcCore;
use bbench_core_gpio::GpioCore;
use bbench_core_proto::protocol::{DeviceInfo, NetConfig, device_flags};
use bbench_core_proto::{Bench, CaptureCore, HostCommand, TxBuffer};
use bbench_core_uart::UartCore;
use bbench_net_tcp::{DEFAULT_PORT, NetCore, STORED_LEN};
use capture::{CLOCK_HZ, CONVERSION_Q8, EDGE_LATENCY};
use core::cell::RefCell;
use core::future::pending;
use embassy_executor::Spawner;
use embassy_net::{Stack, tcp::TcpSocket};
use embassy_time::{Delay, Duration};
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
fn panic(info: &core::panic::PanicInfo) -> ! {
    note::keep(info);
    esp_hal::system::software_reset()
}

#[esp_rtos::main]
async fn main(_spawner: Spawner) {
    let p = esp_hal::init(esp_hal::Config::default().with_cpu_clock(CpuClock::max()));
    // For the radio only.
    esp_alloc::heap_allocator!(size: 96 * 1024);
    let timers = TimerGroup::new(p.TIMG0);
    esp_rtos::start(timers.timer0, p.FROM_CPU_INTR0);

    // Read before the second core starts: it cannot run while the flash is busy.
    let settings = RefCell::new(Settings::new(p.FLASH));
    let mut stored = [0; STORED_LEN];
    let saved = settings.borrow_mut().load(&mut stored);
    let net = NetCore::new(&wifi::STATE, DEFAULT_PORT, CLOCK_HZ);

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
        flags: device_flags::CAN_NET,
        tick_hz: CLOCK_HZ,
        boot_id: Rng::new().random(),
        uid,
        name: board::NAME,
        firmware: concat!("bbench-fw-esp32s3 ", env!("CARGO_PKG_VERSION")),
    };
    let bench = RefCell::new(Bench::new(info, (uarts, logic, rails, net, note::Note::new())));
    static TX: ConstStaticCell<TxBuffer<8192>> = ConstStaticCell::new(TxBuffer::new());
    let tx = TX.take();

    #[cfg(not(feature = "uart-link"))]
    let (rx, port) = esp_hal::usb::usb_serial_jtag::UsbSerialJtag::new(p.USB_DEVICE).into_async().split();
    #[cfg(feature = "uart-link")]
    let (rx, port) = {
        let config = esp_hal::uart::Config::default().with_baudrate(board::LINK_BAUD);
        esp_hal::uart::Uart::new(p.UART0, config).expect("link speed is valid").with_rx(p.GPIO44).with_tx(p.GPIO43).into_async().split()
    };
    let on_cable = |c: HostCommand<'_>| match c {
        HostCommand::JoinNetwork(c) => {
            if settings.borrow_mut().save(&c).is_some() {
                // The radio cannot be set up twice, and a restart is over in a blink.
                esp_hal::system::software_reset();
            }
        }
        c => hardware(c),
    };
    let hosts = async |stack: Option<Stack<'static>>| {
        static BUFFERS: ConstStaticCell<([u8; 1024], [u8; 16 * 1024])> = ConstStaticCell::new(([0; 1024], [0; 16 * 1024]));
        let buffers = BUFFERS.take();
        let network = async |tx: &mut TxBuffer<8192>| network(&bench, tx, stack, buffers).await;
        bbench_net_tcp::serve_cable_first(&bench, tx, rx, port, Delay, capture::now, on_cable, network).await
    };
    match &saved {
        None => hosts(None).await,
        // The radio is only started once there is a network to join.
        Some(c) => {
            wifi::run(p.WIFI, c, hosts).await;
            // Settings the radio refuses would otherwise lock the probe out of USB as well.
            let _ = settings.borrow_mut().save(&NetConfig { ssid: "", password: "" });
            note::keep(&"the radio refused the Wi-Fi settings, now forgotten");
            esp_hal::system::software_reset();
        }
    }
}

fn hardware(c: HostCommand<'_>) {
    if let HostCommand::SetBaud { channel, baud } = c
        && channel < LOGIC
    {
        capture::set_baud(channel as usize, baud);
    }
}

/// Accept hosts on the network, one after the other. Never returns.
async fn network<C: CaptureCore>(
    bench: &RefCell<Bench<C>>,
    tx: &mut TxBuffer<8192>,
    stack: Option<Stack<'static>>,
    (rx_buf, tx_buf): &mut ([u8; 1024], [u8; 16 * 1024]),
) {
    let Some(stack) = stack else { pending().await };
    loop {
        stack.wait_config_up().await;
        let mut socket = TcpSocket::new(stack, rx_buf, tx_buf);
        // Frees the slot when a host vanishes without closing.
        socket.set_timeout(Some(Duration::from_secs(5)));
        socket.set_nagle_enabled(false);
        if socket.accept(DEFAULT_PORT).await.is_err() {
            continue;
        }
        {
            // `hardware` ignores network settings: they are only taken from the cable.
            let (reader, writer) = socket.split();
            bbench_net_tcp::serve(bench, tx, reader, writer, Delay, capture::now, hardware).await;
        }
        socket.abort();
        let _ = socket.flush().await;
    }
}

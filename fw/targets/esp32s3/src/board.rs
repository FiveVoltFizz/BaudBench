//! What is wired where. Edit this file to match your harness: names, units and
//! dividers travel to the host in HELLO, so the desktop app needs no setup.
//! The pins themselves are picked in `main.rs`, next to the peripherals.

use bbench_core_adc::AdcChannel;

pub const NAME: &str = "ESP32-S3 probe";

/// UART receivers: GPIO17 (UART1) and GPIO18 (UART2). Nothing here transmits.
pub const UART_NAMES: [&str; 2] = ["uart1", "uart2"];
pub const BAUD: u32 = 115_200;
/// Speed towards the host, with the `uart-link` feature.
#[cfg(feature = "uart-link")]
pub const LINK_BAUD: u32 = 921_600;

/// Logic inputs GPIO6 to GPIO13, lowest pin first. 3.3 V only. Lines that `ANALOG`
/// claims are left out.
pub const LINES: &[&str] = &["D0", "D1", "D2", "D3", "D4", "D5", "D6", "D7"];
pub const FIRST_LINE: u8 = 6;
/// Pulses shorter than this many microseconds are dropped. 0 keeps everything.
pub const MIN_PULSE_US: u32 = 0;

/// What is measured as a voltage, and on which GPIO. Any of GPIO1 to GPIO10 will do;
/// the pins above share their converter with Wi-Fi. GPIO6 to GPIO10 are also the
/// lines D0 to D4, and a pin listed here stops being a logic line. To see D0 as a
/// waveform, add:
///
///     (6, input("D0")),
pub const ANALOG: &[(u8, AdcChannel)] = &[(1, rail("RAIL0")), (2, rail("RAIL1")), (4, rail("RAIL2")), (5, rail("RAIL3"))];
/// A supply behind a 10k/10k divider, watched for sags. The converter is linear to
/// about 2.9 V at the pin, so this covers rails up to 5.8 V.
#[allow(dead_code)]
const fn rail(name: &'static str) -> AdcChannel {
    // Calibrated readings arrive in millivolts, which is a 12-bit converter
    // with a 4.096 V reference.
    AdcChannel::divider(name, 4096, 12, 10_000, 10_000)
}
/// Any other signal, wired straight to the pin: 0 to 2.9 V.
#[allow(dead_code)]
const fn input(name: &'static str) -> AdcChannel {
    AdcChannel::input(name, 4096, 12)
}
/// Readings per second of each analog input. The converter makes 10,000 in all, so
/// with more than five inputs each one gets its share of that instead.
pub const ANALOG_HZ: u32 = 2_000;

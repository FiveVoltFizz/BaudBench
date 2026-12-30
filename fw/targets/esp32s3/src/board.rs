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

/// Logic inputs GPIO6 to GPIO13, lowest pin first. 3.3 V only.
pub const LINES: &[&str] = &["D0", "D1", "D2", "D3", "D4", "D5", "D6", "D7"];
pub const FIRST_LINE: u32 = 6;
/// Pulses shorter than this many microseconds are dropped. 0 keeps everything.
pub const MIN_PULSE_US: u32 = 0;

/// GPIO1, GPIO2, GPIO4 and GPIO5. The converter is linear to about 2.9 V at the
/// pin, so a 10k/10k divider covers rails up to 5.8 V.
pub const RAILS: [AdcChannel; 4] = [rail("RAIL0"), rail("RAIL1"), rail("RAIL2"), rail("RAIL3")];
const fn rail(name: &'static str) -> AdcChannel {
    // Calibrated readings arrive in millivolts, which is a 12-bit converter
    // with a 4.096 V reference.
    AdcChannel::divider(name, 4096, 12, 10_000, 10_000)
}
/// Per rail.
pub const RAIL_HZ: u32 = 2_000;

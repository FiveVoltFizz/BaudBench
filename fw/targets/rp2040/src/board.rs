//! What is wired where. Edit this file to match your harness: names, units and
//! dividers travel to the host in HELLO, so the desktop app needs no setup.

use bbench_core_adc::AdcChannel;
use embassy_rp::gpio::Pull;

#[cfg(feature = "rp2040")]
pub const NAME: &str = "RP2040 probe";
#[cfg(feature = "rp2350")]
pub const NAME: &str = "RP2350 probe";

/// UART receivers: GP1 (UART0) and GP5 (UART1). Nothing on this probe transmits.
pub const UART_NAMES: [&str; 2] = ["uart0", "uart1"];
pub const BAUD: u32 = 115_200;

/// Logic inputs GP6 to GP13, lowest pin first. 3.3 V only.
pub const LINES: &[&str] = &["D0", "D1", "D2", "D3", "D4", "D5", "D6", "D7"];
/// Keeps unconnected inputs quiet. RP2350 stepping A2 can latch near 2 V with the
/// pull-down on (erratum E9), so there the inputs float: ground the unused ones.
pub const LINE_PULL: Pull = if cfg!(feature = "rp2350") { Pull::None } else { Pull::Down };
/// Pulses shorter than this many microseconds are dropped. 0 keeps everything.
pub const MIN_PULSE_US: u32 = 0;

const VREF_MV: u32 = 3300;
/// GP26 to GP29. The first three expect a 10k/10k divider, for rails up to 6.6 V.
/// GP29 is wired to VSYS through 200k/100k on a Raspberry Pi Pico.
pub const RAILS: [AdcChannel; 4] = [
    AdcChannel::divider("RAIL0", VREF_MV, 12, 10_000, 10_000),
    AdcChannel::divider("RAIL1", VREF_MV, 12, 10_000, 10_000),
    AdcChannel::divider("RAIL2", VREF_MV, 12, 10_000, 10_000),
    AdcChannel::divider("VSYS", VREF_MV, 12, 200_000, 100_000),
];
/// Per rail.
pub const RAIL_HZ: u32 = 5_000;

# BaudBench

**Serial, logic and power on one timeline. See what your board did, in the order it happened.**

BaudBench is an open-source desktop app and probe firmware for bringing up,
debugging and repairing electronics. It is a serial console first: plug in any
USB-UART adapter and read the log. Add a $5 microcontroller board as a probe and
the same window also shows logic edges and power rails, all against one clock.

![BaudBench tracing a brownout: a 3.3 V sag, the reset it caused 212 µs later and the brownout message 53 ms after that](docs/images/hero.png)

A log tells you the board rebooted. It can't tell you that the 3.3 V rail dipped
212 µs before reset, just as the Wi-Fi radio started. BaudBench finds that chain
and draws it, so you know whether to look at a rail, a net or a line of firmware.

> [!NOTE]
> **Version 0.0.5-alpha.** The app runs on macOS and Windows, with simulated boards
> and recordings. Nothing has been verified on real hardware yet, Windows has seen little
> use, and Linux is untested. Addresses, file formats and the plugin interface may still change.
> See [what works today](#what-works-today).

## Try it in a minute, no hardware needed

**On a Mac**, download the disk image from
[Releases](https://github.com/FiveVoltFizz/BaudBench/releases), and drag BaudBench to
Applications. It runs on Apple silicon and Intel, macOS 11 or later. macOS blocks the
first start, because Apple has not checked this app:
[allow it once](docs/setup.md#macos).

**On Windows**, download the zip from the same page, extract all of it and run
`baudbench.exe`. It needs 64-bit Windows 10 or later.
[SmartScreen may warn](docs/setup.md#windows) at the first start.

**On Linux, or to build it yourself,** install [Rust](https://rustup.rs) 1.95 or newer. On Linux, also install
[a few packages](docs/setup.md#linux). Then:

```bash
git clone https://github.com/FiveVoltFizz/BaudBench.git
cd BaudBench
cargo run --release -p baudbench -- fixtures/brownout-bootloop.bbench
```

Press `N` to step through the faults in a board that can't finish booting. Start
the app without a file to pick a simulated board that runs live, using the same
capture code as the firmware.

## What it does

- **Finds the cause.** Rail sags, resets, stuck buses, boot loops, rails that
  never start and alarming console lines are detected as they happen, and linked
  when one follows another.
- **Shares one clock.** Connect several probes and instruments at once. Clock
  drift is corrected continuously, and the app states the uncertainty that remains.
- **Reads the buses.** I²C, SPI, UART and Ethernet PHY traffic is decoded live into
  hex, decimal, binary or ASCII, with the settings found from the signals. See
  [decoding](docs/decoding.md).
- **Listens to CAN.** CAN and CAN FD messages get a lane on the timeline and a table with
  filters. Errors on the bus and messages that stop coming are reported. See [CAN](docs/setup.md#can).
- **Measures.** Cursors snap to edges. Double-click a pulse to get its width.
- **Never hides a loss.** If a buffer overflows, the hole is hatched on every
  lane it touched, with its length and reason.
- **Keeps everything.** Sessions are written to disk while they run, in a format
  that survives a crash and converts to plain JSON lines.
- **Takes any hardware.** Add an instrument or a board of your own with a short
  script, without rebuilding the app. See [below](#add-your-own-hardware).
- **Stays off your board.** Probe firmware only listens: capture pins are inputs with
  at most a weak pull resistor, and never drive a line.

![Hatched areas where the probe's buffer overflowed](docs/images/gaps.png)

![A byte of an SPI flash ID read under the pointer, shown in every base](docs/images/decode.png)

### A serial console on its own

A plain serial adapter opens as a full-window console, with timestamps, filters,
tinted warnings and errors, and an input line. Press `T` to bring in the timeline
and panels.

![The serial console view showing a simulated ESP32-S3 boot log](docs/images/serial.png)

### Add your own hardware

A plugin is a folder with a `plugin.json` and a program in any language that prints
one JSON object per line. The app builds its setup form and puts its readings on the
same timeline as everything else, in their own unit.

![A plugin's fan speed in rpm, alarm lines and events on the timeline, next to a simulated board](docs/images/plugin.png)

This creates one that works, for you to edit:

```bash
cargo run -p bbench-ingest --bin bbench -- plugin new my-sensor
```

A microcontroller doesn't even need a plugin: it can print the same lines over
serial or TCP, as this [Arduino sketch](plugins/arduino/telemetry/telemetry.ino)
does. The [guide](docs/plugins.md) covers both, and `bbench check` tells you what is
wrong with a source you are writing. Plugins run with your permissions, so install
only those you trust.

### Debug your own code

The [Arduino library](docs/arduino.md) shows a running sketch from the inside: variables,
states, how long a block takes and log lines, over Wi-Fi or serial, on the same clock as
your probes. One switch removes all of it from a release build. It is for the ESP32 and
ESP8266, and has not run on a real board yet.

```cpp
BB_SCOPE("control loop");
BB_VALUE("speed", rpm, 0, 6000, "rpm");
BB_LOG("motor on");
```

### Shortcuts

| Key | Action |
|---|---|
| `Ctrl+N` / `Ctrl+O` / `Ctrl+S` | Connect, open or save |
| `N` / `P` | Next or previous incident |
| `F` | Show the whole session, and keep it in view while it grows. Again: back to recent data |
| `Space` | Live: play or pause the view. Capturing continues while it is paused |
| `[` / `]` | Jump to the previous or next edge |
| `Y` | Fit each rail to its lane |
| `D` | Decode SPI, I²C, UART or Ethernet |
| `F11` | Enter or leave full screen |
| `Ctrl+K` | Find any command |

On macOS, use `Cmd` instead of `Ctrl`, and `Ctrl+Cmd+F` for full screen.

In the Probes panel, drag a probe to move it: its lanes on the timeline follow. Right-click
it to remove it. That disconnects it and hides what it recorded, until you bring it back at
the bottom of the panel. The recording you save still contains the hidden data.

## What works today

| Source | Captures | Status |
|---|---|---|
| Any USB-UART adapter | Console text, timed by the computer | Not yet run on hardware |
| RP2040 / RP2350 board over USB | 2 UARTs, 8 lines at 1 MS/s, 4 analog inputs at 5 kS/s | Builds, not yet run on hardware |
| ESP32-S3 board over USB or Wi-Fi | 2 UARTs, 8 lines on a dedicated core, 4 analog inputs at 2 kS/s. [Up to 10](docs/setup.md#analog-inputs) if you give up some lines | Builds, not yet run on hardware |
| [24 MHz 8-channel logic analyzer](docs/setup.md#24-mhz-8-channel-logic-analyzers) (HiLetgo and other Saleae clones), via `sigrok-cli` | 8 lines at up to 24 MS/s | Tested against a stand-in for `sigrok-cli` |
| [Kingst LA1010 logic analyzer](docs/setup.md#kingst-la1010), via a development version of `sigrok-cli` | 16 lines at up to 16 MS/s, or 3 at 100 MS/s | Tested against a stand-in for `sigrok-cli`, never on a real LA1010 |
| Other sigrok logic analyzers | Up to 16 lines | Tested against a stand-in for `sigrok-cli` |
| Rigol oscilloscope over the network, via a [plugin](plugins/scpi-scope) | What is on its screen, up to 4 channels | Tested against a stand-in for the scope |
| Arduino Mega 2560 over USB, or Ethernet with a shield | For 5 V boards: 3 UARTs, 8 lines at 20 kS/s, 16 analog inputs at 500 S/s | Tested on a simulated chip, not yet run on hardware |
| [ShieldBuddy TC375](docs/setup.md#shieldbuddy-tc375) over USB | CAN and CAN FD. For 5 V boards: 3 UARTs, up to 13 lines, up to 16 analog inputs at 2 kS/s | Partly tested on a computer. The code for the chip itself has not been compiled or run yet |
| Your own ESP32 or ESP8266 sketch, with the [library](docs/arduino.md) | Variables, states, timings and logs | Tested on a computer, not yet run on hardware |
| Your own hardware | Anything a script can read or a board can print | [How to add it](docs/plugins.md) |
| [Digilent Digital Discovery](docs/setup.md#digilent-digital-discovery) | Up to 32 lines, 8 of them at 20 MS/s | Tested against a stand-in for the SDK |
| Digilent Analog Discovery | Analog inputs; digital inputs are not supported yet | Tested against a stand-in for the SDK |

STM32 has a [porting guide](docs/porting.md#stm32) but no firmware yet.

**Reports from real hardware are the most useful contribution right now**,
including the ones that say it didn't work.

## Use it on a board

Read [board safety](docs/board-safety.md) first: probe inputs take 3.3 V at most,
or 5 V on an Arduino Mega or a ShieldBuddy TC375.

To turn a Raspberry Pi Pico, a Pico 2 or an ESP32-S3 board into a probe, choose **Set up
a board as a probe** in the app and follow the steps on screen. It replaces the program on
the board. This needs firmware images, which an app you built yourself lacks until you
[build them](docs/setup.md#build-the-firmware-images). It has not been tried on a real board yet.

Pins and names are in `board.rs`, one for the [RP2040](fw/targets/rp2040/src/board.rs) and one for
the [ESP32-S3](fw/targets/esp32s3/src/board.rs). They travel to the app with the data, so there is
nothing to configure on the computer. Every pin that can measure a voltage can be an
[analog input](docs/setup.md#analog-inputs): a supply that is watched for sags, or any other signal.
On the ESP32-S3 that includes lines D0 to D4.

For 5 V boards there is the [Arduino Mega](docs/setup.md#arduino-mega-2560): a sketch you upload with the
Arduino IDE, with sixteen analog inputs. Plug in an Ethernet shield and it also streams over the network.

For CAN there is firmware for the [ShieldBuddy TC375](docs/setup.md#shieldbuddy-tc375), written in C++ with
free tools. It is new, and nobody has run it on the board yet.

An ESP32-S3 can also stream over Wi-Fi: click **Wi-Fi** in the Probes
panel to tell it your network. The [setup guide](docs/setup.md) covers other boards, instruments,
drivers and serial port permissions.

## Command line

`bbench` does the same work without a window:

```bash
cargo run --release -p bbench-ingest --bin bbench -- report fixtures/brownout-bootloop.bbench
```

It also has `capture` to record, `convert` to go to and from JSON lines, `wifi` to
put a probe on your network, `ports` to list serial ports, and `plugin` and `check`
to add [your own hardware](docs/plugins.md).

## How it fits together

```mermaid
flowchart LR
    T[Your board] --> P[Microcontroller probe]
    T --> U[USB-UART adapter]
    T --> L[Logic analyzer or scope]
    P -->|USB or TCP| I[Ingest engine]
    U --> I
    L -->|plugins| I
    I --> D[Desktop app]
    I <--> R[(Recordings)]
```

Every source speaks one wire format, so the app never needs to know what kind of
probe is attached. You can port the firmware without touching the UI, and work on
the UI from recordings without any hardware.

| Folder | Contents |
|---|---|
| [`protocol/`](protocol) | Wire format, generated C header, golden test vectors |
| [`fw/`](fw) | Capture cores, transports, one crate per chip in `targets/`, and the Arduino library |
| [`host/`](host) | Ingest engine and CLI, built-in instrument plugins, timeline, desktop app |
| [`plugins/`](plugins) | Example plugins to copy: a template, an oscilloscope, an Arduino sketch |
| [`fixtures/`](fixtures) | Recordings with known faults, for tests and UI work |
| [`docs/`](docs) | Guides, listed below |

## Documentation

- [Setup](docs/setup.md): install, drivers, flashing and connection addresses
- [Board safety](docs/board-safety.md): limits and protection, before you connect anything
- [Add your own hardware](docs/plugins.md): plugins and JSON lines, in any language
- [Debug a running sketch](docs/arduino.md): the Arduino library
- [Wire format](docs/wire-spec.md): the protocol, byte by byte
- [Porting](docs/porting.md): bring the firmware to another microcontroller
- [Development](docs/development.md): how the code is laid out, fixtures and checks
- [Contributing](CONTRIBUTING.md): where to start

## Licence

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. The IBM Plex
fonts are under the [SIL Open Font License](host/ui-timeline/assets/fonts/OFL.txt).
`sigrok-cli` and the WaveForms SDK are separate programs that you install yourself.

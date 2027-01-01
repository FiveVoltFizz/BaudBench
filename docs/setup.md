# Setup

## Desktop app

Install [Rust](https://rustup.rs) 1.95 or newer, then:

```bash
cargo build --release
```

The binaries are `baudbench` and `bbench` in `target/release`, along with the
sigrok worker and the Digilent plugin. Keep those two next to `baudbench`, or
point `BBENCH_PLUGIN_DIR` at them.

### Linux

```bash
sudo apt install pkg-config libudev-dev libxkbcommon-dev libwayland-dev
```

Serial ports belong to the `dialout` group (`uucp` on Arch). Log out and in after:

```bash
sudo usermod -aG dialout $USER
```

If a port is busy for the first seconds after plugging in, ModemManager is probing
it. This rule keeps it away from BaudBench probes and grants access to them. Save
it as `/etc/udev/rules.d/60-baudbench.rules`, then replug:

```
ATTRS{idVendor}=="1209", ATTRS{idProduct}=="0001", ENV{ID_MM_DEVICE_IGNORE}="1", TAG+="uaccess"
ATTRS{idVendor}=="303a", ATTRS{idProduct}=="1001", ENV{ID_MM_DEVICE_IGNORE}="1", TAG+="uaccess"
```

The window needs Vulkan or OpenGL 3.3.

### macOS

The disk image in [Releases](https://github.com/FiveVoltFizz/BaudBench/releases) needs
no Rust. It is not notarized by Apple, so macOS refuses to open it at first. Try to open
it once, then go to **System Settings > Privacy & Security** and choose **Open Anyway**.
The command line tool is inside: `/Applications/BaudBench.app/Contents/MacOS/bbench`.

`packaging/macos.sh` builds the same disk image from source. It needs the tools to
[build the firmware images](#build-the-firmware-images) too.

macOS asks once whether BaudBench may use removable drives. A Pico in boot mode is one.

Probes and common USB-UART adapters need no driver. Use the `cu.` port, not `tty.`,
which waits for a carrier signal; the app lists only the former.

### Windows

The zip in [Releases](https://github.com/FiveVoltFizz/BaudBench/releases) needs no Rust.
Extract all of it and keep the files together, because the app looks for its firmware and
helpers next to itself. It is not code signed, so SmartScreen may warn at the first start:
choose **More info**, then **Run anyway**.

The "Windows package" workflow on GitHub builds these programs. The firmware folder is
added from `packaging/firmware.sh`.

`packaging/windows.sh` builds the same zip and an installer from source, in Git Bash. It
needs [NSIS](https://nsis.sourceforge.io), Python and the
[firmware images](#build-the-firmware-images). The installer needs no administrator: it
installs for your account, adds BaudBench to the Start menu and to Windows' list of
installed apps, and keeps your recordings and plugins when it updates or uninstalls.

Windows 10 and later drive the probes with the built-in `usbser.sys`. Adapters may
need the CP210x or CH340 driver from their vendor.

An fx2lafw analyzer needs the WinUSB driver instead of its own. Use the Zadig tool
that ships with sigrok, and replace the driver of the logic analyzer only: Zadig
lists every USB device, and changing the wrong one disables it. The analyzer
appears as a second device once its firmware is loaded, so do this twice.
A [Kingst LA1010](#kingst-la1010) needs WinUSB too.

## Set up a board as a probe

In the app, choose **Set up a board as a probe**, on the start screen or under **Connect**.

| Board | How to plug it in |
|---|---|
| Raspberry Pi Pico, Pico 2 and other RP2040 or RP2350 | Hold BOOTSEL while plugging it in, then let go |
| ESP32-S3 | Just plug it in, through the port labelled USB if it has two |

Pick the board, confirm, and connect when it is done. The program that was on the board
is erased. The same steps update a probe, and an ESP32-S3 keeps its Wi-Fi settings.

- An ESP32-S3 is asked for its chip type first. Any other chip is left as it is. Afterwards
  the app compares what is on the board with what it sent.
- If an ESP32-S3 does not answer, hold BOOT, tap RESET, release BOOT and try again.
- **Use another file** takes firmware you changed: a `.uf2`, or for the ESP32-S3 a `.bin`
  made with `espflash save-image --chip esp32s3 --merge`.

This is tested against a simulated chip and a stand-in drive, not yet on a real board.

### Build the firmware images

An app built with `cargo build` finds them in `target/firmware`. With the tools from the
two sections below installed, build them all:

```bash
packaging/firmware.sh
```

`BBENCH_FIRMWARE_DIR` points the app at another folder.

## RP2040 and RP2350

To build and flash by hand instead:


```bash
rustup target add thumbv6m-none-eabi thumbv8m.main-none-eabihf
```

Run these in `fw/targets/rp2040`:

```bash
cargo rp2040
```

```bash
cargo rp2350
```

Flash the result from `target/<target>/release/bbench-fw-rp2040` with `picotool
load -x -t elf` or a debug probe. `elf2uf2-rs -d` also works for RP2040.

| Pin | Signal |
|---|---|
| GP1, GP5 | UART receivers |
| GP6 to GP13 | Logic lines D0 to D7 |
| GP26, GP27, GP28 | [Analog](#analog-inputs): rails through 10k/10k |
| GP29 | Analog: VSYS, already divided on a Raspberry Pi Pico |

On a Pico W, GP29 is shared with the radio and reads nonsense.

## ESP32-S3

To build and flash by hand instead. Its processor needs Espressif's compiler:

```bash
cargo install espup espflash --locked && espup install --targets esp32s3
```

Connect through the port labelled USB, not UART, load the environment file that
`espup` wrote, and flash. Both in `fw/targets/esp32s3`:

```bash
. ~/export-esp.sh
```

```bash
cargo run --release
```

If the port does not show up, hold BOOT, tap RESET, release BOOT and try again.

### Over the network

The same firmware also serves the network. While the probe is on USB, click its
**Wi-Fi** row in the Probes panel, or use the command line, which asks for the
password:

```bash
bbench wifi /dev/cu.usbmodem101 "my network"
```

The probe stores the settings, restarts, and reports an address such as
`tcp://192.168.1.50:7373`. Connect to that from any computer on the network. Run
the command without a network name to see the address again, or with `--forget`.

- Only 2.4 GHz networks with WPA2 or no password work.
- One host at a time. USB wins: a network host is dropped as soon as something
  talks on the cable, and can come back 3 seconds after it goes quiet.
- The stream is neither encrypted nor authenticated, and it carries whatever the
  console prints. Keep it on a network you trust.
- The password is stored unencrypted in the probe's flash. Forget the network
  before giving the board away. Recordings contain the probe's address, but not
  the network's name or password.

### Boards without a USB port on the chip

The app picks the right firmware for these. By hand, if the only connector is a
USB-UART adapter on GPIO43 and GPIO44, build with
`--features uart-link` and connect to `serial:///dev/ttyUSB0?baud=921600`.

| Pin | Signal |
|---|---|
| GPIO17, GPIO18 | UART receivers |
| GPIO6 to GPIO13 | Logic lines D0 to D7. D0 to D4 can be analog instead |
| GPIO1, GPIO2, GPIO4, GPIO5 | [Analog](#analog-inputs): rails through 10k/10k |
| GPIO3 | Free, can be analog |

## Arduino Mega 2560

A cheap probe for 5 V boards, with sixteen analog inputs. It is an Arduino sketch, so the app's
**Set up a board as a probe** does not cover it. In the Arduino IDE:

1. Under **Tools > Manage Libraries**, install **Ethernet**. It is needed even without a shield.
2. Open [`fw/arduino/MegaProbe`](../fw/arduino/MegaProbe). Names, pins and dividers are in `board.h`.
3. Measure the board's 5V pin and put the result in `SUPPLY_MV`. Every analog reading is compared
   with that voltage, and USB gives anything from 4.6 to 5.2 V.
4. Choose **Arduino Mega or Mega 2560** and the port, then upload.

Then connect to the serial port in BaudBench. It finds the speed by itself. Close the Arduino serial
monitor first. Connecting over USB restarts the probe, like any program that opens the port of a Mega.

| Pin | Signal |
|---|---|
| 19, 17, 15 | UART receivers `uart1`, `uart2` and `uart3`, at 115200 until you change it in the app |
| 22 to 29 | Logic lines D0 to D7 |
| A0 to A3 | [Analog](#analog-inputs): rails up to 5 V, wired directly |
| A4 to A15 | Analog: inputs, 0 to 5 V |
| 4, 10, 50 to 53 | Used by the Ethernet shield. Leave them empty: even without a shield, the probe drives some of them for a moment when it starts |

### With an Ethernet shield

Plug in a shield with a W5100, W5200 or W5500 chip and a network cable. The same sketch finds it at
the next start and gets an address from your router. To see it, connect over USB once: it is
in the **LAN** row in the Probes panel. Then connect to that address, such as `tcp://192.168.1.50:7373`, from
any computer on the network.

- Without a router, as on a cable straight to a computer, the probe picks an address that starts
  with 169.254. For a fixed one, set `STATIC_IP` in `board.h`.
- One host at a time. USB wins, and the network can come back 3 seconds after USB goes quiet.
- The stream is neither encrypted nor authenticated, and it carries whatever the console prints.
  Keep it on a network you trust.

### What it can keep up with

These limits come from running the compiled sketch on a simulated chip:

- **All analog inputs, the logic lines and one console printing nonstop at 115200** is what it
  manages, over USB or a W5500 shield. USB is then almost full, and now and then a few characters
  go missing.
- **More than that overflows:** two busy consoles, or one on a W5100 shield. What is lost
  is marked as a gap. Consoles that print now and then are no problem. Taking unused analog inputs out of
  `board.h` frees the most room.
- **Logic lines show levels, not buses.** They are looked at every 50 µs, so a shorter pulse can be missed,
  and SPI or I²C cannot be decoded. Use another probe for those.

## ShieldBuddy TC375

A probe for CAN and CAN FD, on Hitex's board with an Infineon AURIX TC375 (KIT_A2G_TC375_ARD_SB). It also
has three serial receivers, logic lines and up to sixteen analog inputs, all for 5 V signals.

**This firmware has never run on a real board.** Its messages and timing are tested on a computer. The part
that drives the chip has not been compiled yet: the CI job `tc375` is set up to do that.

**1. Get the firmware.** Names, pins, dividers and bit rates are in
[`board.h`](../fw/targets/tc375/board.h). Building needs two free downloads, on Linux or Windows:

- The [TriCore GCC](https://github.com/NoMore201/tricore-gcc-toolchain/releases) compiler, with its `bin` folder on
  the `PATH`. There is none for macOS.
- Infineon's [iLLD drivers](https://github.com/Infineon/illd_release_tc3x)

Then, in `fw/targets/tc375`:

```bash
make ILLD=/path/to/illd_release_tc3x
```

Without the compiler, let GitHub build it: a CI run that succeeds has the result as `tc375-firmware`.

**2. Put it on the board** with Infineon's free Memtool, on Windows. Open `tc375.hex` and program it into the
program flash (PFLASH). Leave the UCB sections alone: wrong values there can lock the chip for good.

Fit jumper **JP601**, or the board's supply chip resets everything after 0.6 seconds.

**3. Connect** to its serial port in BaudBench, which finds the speed by itself.

| Pin | Signal |
|---|---|
| CAN header, 2 and 1 | CANH and CANL. 500 kbit/s and 2 Mbit/s for CAN FD data. Change the first in the app: right-click the lane |
| 0, 15, 17 | UART receivers `uart0`, `uart1` and `uart2`, at 115200 until you change it in the app |
| 25, 27, 29, 31, 33, 35, 37, 39 | Logic lines D0 to D7 |
| 26, 28, 30, 32, 34 | Five more lines, if you add names for them to `LINES` |
| A0 to A3 | [Analog](#analog-inputs): rails up to 5 V, wired directly |
| A4 to A11 | Analog: inputs, 0 to 5 V |

- The CAN header has a terminator. See [board safety](board-safety.md#can) before you connect it to a bus.
- **For 12 V,** put 30k and 10k in front of an analog pin and write `rail(A0, "VBAT", 30000, 10000)`.
- **At the wrong bit rate** the app shows only errors. The bit rate has to be known: it is not detected.
- USB carries about 200 kB per second. A busy 500 kbit/s bus fits in that with everything else, but fast
  logic signals do not. What is lost is marked as a gap.

## CAN

A CAN bus gets a lane on the timeline and a **CAN** tab next to the console. Any source can supply one: the
ShieldBuddy above, or an adapter through a [plugin](plugins.md#can-messages). To try it without hardware, open
`fixtures/can-dropout.bbench`.

The table lists every message, or with **By ID** the latest one of each identifier, how often it comes, and
which bytes changed. The filter takes identifiers in hexadecimal, and the lane follows it:

| Filter | Shows |
|---|---|
| `0C0 1A0` | These two |
| `100-1FF` | A range |
| `7xx` | Any digit in place of `x` |
| `!7DF` | All but this one |
| `err` | Errors on the bus |

Right-click a message to filter by it. Named signals from DBC files are not supported yet.

## Analog inputs

On the RP2040 and ESP32-S3, the stock firmware reads four voltages, as supplies behind a 10k/10k
divider. To measure something else, edit `ANALOG` in the target's `board.rs`, then build and flash it
again. On the Mega and the TC375 the list is in `board.h`.

| | RP2040 and RP2350 | ESP32-S3 | Arduino Mega | ShieldBuddy TC375 |
|---|---|---|---|---|
| Pins | GP26 to GP29 | Any of GPIO1 to GPIO10 | A0 to A15 | A0 to A15 |
| Range at the pin | 0 to 3.3 V | 0 to about 2.9 V | 0 to 5 V | 0 to 5 V |
| Readings per second | 5,000 each | 2,000 each, or 10,000 shared by more than five | 8,000 shared: 500 each with all sixteen | 2,000 each |
| Steps | 12 bits | 12 bits | 10 bits, about 5 mV | 12 bits |

There are two kinds of input. Both read in volts:

- **A rail** sits behind a divider and is watched: sags, overshoot and a supply that never
  starts are reported.
- **An input** is any other signal, wired straight to the pin, such as a potentiometer or a
  sensor. It is only drawn, because it is meant to move.

This gives the ESP32-S3 a potentiometer on GPIO3, and shows line D0 as a waveform:

```rust
pub const ANALOG: &[(u8, AdcChannel)] = &[
    (1, rail("RAIL0")),
    (2, rail("RAIL1")),
    (3, input("POT")),
    (6, input("D0")),
];
```

A pin listed here stops being a logic line, and the other lines keep their names. GPIO11
and up share their converter with Wi-Fi, so the build refuses them.

On the RP2040, replace an entry with `AdcChannel::input("POT", VREF_MV, 12)`. All four of its
analog pins are in the list already, and its logic lines cannot measure voltages.

On the Mega and the TC375, a divider is written as its two resistors, in ohms. This is a 12 V supply behind 20k
and 10k:

```cpp
rail(A0, "VIN", 20000, 10000),
```

- **This shows levels and slow changes, not fast edges.** At 2,000 readings per second,
  anything above a few hundred hertz is misread. Keep serial and bus signals on logic lines.
- **An unconnected input floats** and shows noise. Ground it or take it out of the list.
- The pins are as fragile as ever: see [board safety](board-safety.md).

## 24 MHz 8-channel logic analyzers

This covers the HiLetgo analyzer and the many others built on the Cypress FX2 chip
as copies of the first Saleae Logic. They have no firmware of their own: sigrok's
open `fx2lafw` is loaded each time one is plugged in.

1. Install sigrok:

   | System | Install |
   |---|---|
   | macOS | `brew install sigrok-cli` |
   | Linux | `sigrok-cli`, `sigrok-firmware-fx2lafw` and sigrok's udev rules, from your package manager |
   | Windows | `sigrok-cli` from [sigrok.org](https://sigrok.org/wiki/Downloads), then the [WinUSB driver](#windows) |

2. Close PulseView and Saleae Logic, since only one program can use the analyzer.
3. In BaudBench, choose **Connect**, then **24 MHz 8-channel logic analyzer**.
   Or connect to an address:

   ```
   fx2://?rate=4MHz&channels=D0=SCL,D1=SDA
   ```

**Before you wire it up**

- Connect GND first. Inputs take −0.5 to 5.25 V, never RS-232 or 12 V.
- Below 0.8 V reads as low and above 2.0 V as high. 1.8 V logic may not register.
- D0 is the first input. Some cases print it as CH1, so CH1 to CH8 are D0 to D7.

**Choosing a rate**

- Pick at least four times the fastest signal: 1 MHz is plenty for 115200 baud, 4 MHz
  for 400 kHz I²C. At 24 MHz a pulse is measured to ±42 ns.
- 24 MHz needs most of a USB 2.0 bus. If capture stops, use a port without a hub, or
  a lower rate.
- Every change takes about 13 bytes of memory. Slow and bursty signals run for hours,
  but a 4 MHz clock that never pauses fills 100 MB per second.

The analyzer's samples wait in USB buffers, so it is placed on the timeline to within
some milliseconds. Times between its own channels are exact. To line it up with another
probe, let both see one net under the same name, and accept the alignment the app
then suggests.

With several analyzers, **Find devices** lists their USB addresses, as in `fx2://1.5`.
The address changes each time one is plugged in.

## Kingst LA1010

16 channels, through sigrok. **Nobody has tried this on a real LA1010 yet.** BaudBench was
tested against a stand-in, and sigrok lists the LA1010 as untested, though it has tested
other Kingst models with the same driver. Please
[report](https://github.com/FiveVoltFizz/BaudBench/issues) what happens on yours.

**1. Install a development version of sigrok.** The latest release, 0.5.2 of its library,
does not know Kingst analyzers, and package managers install that one.

| System | Install |
|---|---|
| macOS | `brew install --HEAD libsigrok sigrok-cli`, which builds them. If you have the release, first run `brew uninstall sigrok-cli libsigrok` |
| Linux | The nightly `sigrok-cli` AppImage from [sigrok.org](https://sigrok.org/wiki/Downloads), made executable. Set `SIGROK_CLI` to where it is |
| Windows | The nightly `sigrok-cli` installer from [sigrok.org](https://sigrok.org/wiki/Downloads). Then give the analyzer the WinUSB driver with [Zadig](#windows). Kingst's own software needs its original driver back |

On Linux, save this as `/etc/udev/rules.d/60-kingst.rules`, then plug the analyzer in again:

```
ATTRS{idVendor}=="77a1", ATTRS{idProduct}=="01a2", TAG+="uaccess"
```

**2. Extract the firmware.** The analyzer forgets its firmware when unplugged. The files
belong to Kingst, so neither BaudBench nor sigrok can include them. sigrok has a script
that takes them out of Kingst's software. It needs Python 3 and reads only the Linux
version, but runs on any system:

1. Download KingstVIS for Linux from [Kingst](http://www.qdkingst.com/en/download) and unpack it.
   The script was made for versions 3.5, so an older one may work if the latest does not.
2. Get the script, and run it on the program called `KingstVIS`:

   ```bash
   git clone https://github.com/sigrokproject/sigrok-util
   python3 sigrok-util/firmware/kingst-la/sigrok-fwextract-kingst-la2016 path/to/KingstVIS
   ```

3. It writes many files. Put `kingst-la-01a2.fw` and all that start with `kingst-la1010`
   in `~/.local/share/sigrok-firmware`, or `%LOCALAPPDATA%\sigrok-firmware` on Windows.
   For any other folder, fill in **Firmware folder** when you connect.

**3. Connect.** Close KingstVIS and PulseView, choose **Connect**, then **Kingst LA1010
logic analyzer**. Or connect to an address:

```
la1010://?rate=10MHz&channels=CH0=SCL,CH1=SDA&threshold=1.4V
```

**Channels and rate.** The LA1010 has no memory, so every sample has to fit through USB as
it is taken:

| Channels | Highest rate |
|---|---|
| 1 to 3 | 100 MHz |
| 4 to 6 | 50 MHz |
| 7 to 9 | 32 MHz |
| 10 to 15 | 20 MHz |
| 16 | 16 MHz |

These are the limits of the USB connection. A slower computer or a shared hub may manage less.

**Lost samples.** sigrok does not report them, so BaudBench compares the number of samples
with the clock. When some are missing, it hatches the stretch in doubt on the timeline, says
so and starts the capture again. It takes a few seconds to notice. It cannot see a single loss
shorter than about 0.1 s, or 0.6 s at low rates, after which times would be off by that much.

**Threshold.** The voltage above which a line counts as high, about half the supply:
0.9 V for 1.8 V logic, 1.4 V for 3.3 V, 2.5 V for 5 V CMOS. Connect GND first.

Samples arrive in blocks, so the timeline can lag: well under a second at 10 MHz, but about
4 s with 16 channels at 1 MHz. As with other USB analyzers, it is placed on the timeline
only roughly, and times between its own channels are exact. Align it on a net another probe also sees.

## Other sigrok analyzers

Any driver with a logic mode works, with up to 16 channels:

```
sigrok://fx2lafw?rate=1000000&channels=D0=SCL,D1=SDA
```

Set `SIGROK_CLI` if BaudBench does not find the program.

## Digilent Digital Discovery

1. Install [WaveForms](https://digilent.com/shop/software/digilent-waveforms/), which
   includes the SDK, and close it: only one program can use the instrument.
2. In BaudBench, choose **Connect**, then **Digilent Digital Discovery**. Or connect to:

   ```
   digital-discovery://?channels=DIN0=SCL,DIN1=SDA,DIO24=nRST&level=3.3V&rate=5MHz
   ```

**Logic level.** Set it to the supply of the logic you measure, since it decides what
counts as high. The inputs accept 5 V logic: choose 3.3 V for it. Connect GND first.

**Channels and rate.** Recording never stops, so it has to fit through USB, which
carries about 20 MB/s. BaudBench picks the narrowest format that has all your channels:

| Channels | Fits up to about |
|---|---|
| Within DIN0 to DIN7, or DIO24 to DIO31 | 20 MHz |
| Within DIN0 to DIN15, or DIO24 to DIO39 | 10 MHz |
| Any other mix, up to 32 | 5 MHz |

DIN16 to DIN23 cannot be recorded together with DIO32 to DIO39. If USB falls behind,
the lost stretch is hatched on the timeline. The 800 MS/s of the data sheet are for
short bursts into the instrument's own memory. Use WaveForms for those.

**It only listens.** Connecting stops a pattern generator that WaveForms left running,
makes every DIO pin an input and keeps the VIO supply off.

As with other USB analyzers, it is placed on the timeline to within some milliseconds,
and times between its own channels are exact. Align it on a net another probe also sees.

## Other Digilent instruments

The analog inputs of an Analog Discovery and its relatives. Install WaveForms, then
connect to:

```
digilent://0?rate=100000&ch1=VDD&ch2=VIO&range=5
```

Set `BBENCH_DWF` if the library is somewhere unusual. Its digital inputs are
not read yet.

## Addresses

| Address | Source |
|---|---|
| `serial:///dev/ttyACM0`, `serial://COM5` | Probe on USB. `?baud=` for one behind a UART adapter |
| `tcp://192.168.1.50:7373`, `udp://…` | Probe on the network |
| `uart:///dev/ttyUSB0?baud=115200&name=console` | Plain USB-UART adapter |
| `serial://…?speaks=lines`, `tcp://…?speaks=lines` | Board that prints [JSON lines](plugins.md#json-lines) |
| `fx2://` | [24 MHz 8-channel logic analyzer](#24-mhz-8-channel-logic-analyzers) |
| `la1010://` | [Kingst LA1010](#kingst-la1010) |
| `digital-discovery://` | [Digilent Digital Discovery](#digilent-digital-discovery) |
| `sigrok://…`, `digilent://…`, others | A [plugin](plugins.md) |
| `sim://brownout-bootloop` | Simulated board. `?wifi` adds a pretend radio |

Both `baudbench` and `bbench capture` accept any number of them.

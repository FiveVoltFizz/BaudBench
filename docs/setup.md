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
| GP26, GP27, GP28 | Rails through 10k/10k |
| GP29 | VSYS, already divided on a Raspberry Pi Pico |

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
| GPIO6 to GPIO13 | Logic lines D0 to D7 |
| GPIO1, GPIO2, GPIO4, GPIO5 | Rails through 10k/10k |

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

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

Probes and common USB-UART adapters need no driver. Use the `cu.` port, not `tty.`,
which waits for a carrier signal; the app lists only the former.

### Windows

Windows 10 and later drive the probes with the built-in `usbser.sys`. Adapters may
need the CP210x or CH340 driver from their vendor.

An fx2lafw analyzer needs the WinUSB driver instead of its own. Use the Zadig tool
that ships with sigrok, and replace the driver of the logic analyzer only: Zadig
lists every USB device, and changing the wrong one disables it. The analyzer
appears as a second device once its firmware is loaded, so do this twice.

## RP2040 and RP2350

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

Its processor needs Espressif's compiler:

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

If the only connector is a USB-UART adapter on GPIO43 and GPIO44, build with
`--features uart-link` and connect to `serial:///dev/ttyUSB0?baud=921600`.

| Pin | Signal |
|---|---|
| GPIO17, GPIO18 | UART receivers |
| GPIO6 to GPIO13 | Logic lines D0 to D7 |
| GPIO1, GPIO2, GPIO4, GPIO5 | Rails through 10k/10k |

## fx2lafw logic analyzers

Install `sigrok-cli` from your package manager or [sigrok.org](https://sigrok.org/wiki/Downloads),
including the `sigrok-firmware-fx2lafw` package on Linux. Check that
`sigrok-cli --scan` finds the device. Then set it up under **Connect**, or connect to:

```
sigrok://fx2lafw?rate=1000000&channels=D0=SCL,D1=SDA
```

Other drivers with a logic mode work the same way. Set `SIGROK_CLI` if the program
is not on the path. The analyzer cannot answer clock requests, so align it once on
a net that another probe also sees. The app suggests this when it finds one.

## Digilent instruments

Install WaveForms, including its SDK, then connect to:

```
digilent://0?rate=100000&ch1=VDD&ch2=VIO&range=5
```

Set `BBENCH_DWF` if the library is somewhere unusual. Only analog inputs are read.

## Addresses

| Address | Source |
|---|---|
| `serial:///dev/ttyACM0`, `serial://COM5` | Probe on USB. `?baud=` for one behind a UART adapter |
| `tcp://192.168.1.50:7373`, `udp://…` | Probe on the network |
| `uart:///dev/ttyUSB0?baud=115200&name=console` | Plain USB-UART adapter |
| `serial://…?speaks=lines`, `tcp://…?speaks=lines` | Board that prints [JSON lines](plugins.md#json-lines) |
| `sigrok://…`, `digilent://…`, others | A [plugin](plugins.md) |
| `sim://brownout-bootloop` | Simulated board. `?wifi` adds a pretend radio |

Both `baudbench` and `bbench capture` accept any number of them.

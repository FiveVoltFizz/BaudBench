# Development

```
probe ── wire frames ── link ── engine ── Record ──► Session ──► timeline, console, panels
                                             └──► .bbench on disk
```

A `Session` is built from `Record`s only, live or replayed. If a bug shows up on
hardware, its recording reproduces it.

## Where things are

| | |
|---|---|
| `ingest-core/plugin.rs` | Finds and runs [plugins](plugins.md) |
| `ingest-core/lines.rs` | Turns JSON lines into frames |
| `ingest-core/clock.rs` | Offset and drift estimation |
| `ingest-core/pyramid.rs` | Min/max levels that keep any zoom fast |
| `ingest-core/analyze.rs` | Fault detectors. Session groups their findings into incidents |
| `ingest-core/sim.rs` | Virtual boards, wired to the real firmware cores |
| `flasher` | Puts firmware on boards: UF2 drives, and the boot code of the ESP32-S3 |
| `ui-timeline` | Timeline and console widgets, theme, trace shader. Works in any egui app |
| `desktop-app/commands.rs` | Every action in one table: button, shortcut, palette |

## Fixtures

They come from the simulator, not from real boards. After changing it on purpose:

```bash
cargo run --release -p bbench-ingest --bin bbench -- fixtures fixtures
```

The test that compares them byte for byte runs on Apple silicon only, because the
last digit of `sin` and `exp` differs between platforms.

After changing the protocol:

```bash
cargo run -p bbench-protocol --features std --bin bbench-protogen
```

It also updates the copy of the C header in the Arduino library.

## Arduino library

`host/ingest-core/tests/arduino.rs` compiles it with the computer's own C++ compiler,
with [stand-ins](../fw/arduino/test/shim) for the Arduino core, and connects the engine
to it. This needs no board and runs with the other tests. CI also compiles the example
for both chips.

## App icon

`host/desktop-app/icon` holds one SVG per size range, because fine lines blur away
when a large icon is shrunk. After editing one, render the set on a Mac with Xcode:

```bash
cd host/desktop-app/icon && cargo run --release
```

| SVG | Used at |
|---|---|
| `tiny.svg` | 16 px |
| `tiny24.svg` | 20 and 24 px |
| `small.svg` | 32 to 48 px, and 64 px on Windows and Linux |
| `medium.svg` | 64 px on macOS, and 128 px |
| `full.svg` | 256 px and up |
| `BaudBench.icon` | Every size on macOS 26 and later, which shape and shade it themselves |

The app loads `out/window.png` while it runs, or `out/dock.png` on a Mac when started
outside its bundle. `packaging/macos.sh` puts `out/BaudBench.icns` and `out/Assets.car` into
the Mac app, and `host/windows-exe.rs` puts `out/BaudBench.ico`
into the Windows programs. The Linux `hicolor` folder is ready for installers.

The website has its own copies: `site/icon.svg` is `small.svg`, `site/mark.svg` is the
two lines without the tile, and `site/apple-touch-icon.png` is `full.svg` without
round corners, because iOS adds them.

## Screenshots

`--shot` renders one frame to a file and exits, which also makes UI changes easy
to compare:

```bash
cargo run -p baudbench -- fixtures/brownout-bootloop.bbench --incident 2 --shot out.png
```

| Option | |
|---|---|
| `--size 1440x900` | Window size in points |
| `--incident 2` | Focus an incident, counting from 1 |
| `--pointer 700,480` | Rest the pointer there, to show what appears on hover |
| `--click 1200,190` | Click there first. Repeat it for a sequence |
| `--range 1.8,3.6` | Visible range in seconds |
| `--cursors 1.49,1.54` | Place A and B |
| `--open connect` | `connect`, `connect:<scheme>`, `palette` or `wifi`; or tabs, such as `decode,buses` or `measure`; `bytes` shows serial data in hex |
| `--wait 4` | Let live sources run first |
| `--light` | Light theme |

Any address can be given instead of a file.

## Checking the ESP32-S3 target without its toolchain

Stock Rust cannot link for Xtensa, but it can type-check. In `fw/targets/esp32s3`:

```bash
RUSTC_BOOTSTRAP=1 cargo +stable check --release
```

This needs `rustup component add rust-src`. Ignore the warnings about an
unrecognized processor.

# Add your own hardware

Anything that can be read by a program or can print text can be a source in
BaudBench: a sensor board, a USB logic analyzer, an oscilloscope with a network
port. You don't need to change or rebuild BaudBench.

| Your hardware | Do this |
|---|---|
| A microcontroller you can program | Print [JSON lines](#json-lines) over serial or TCP. No plugin needed: start from the [Arduino sketch](../plugins/arduino/telemetry/telemetry.ino) |
| A sketch you are debugging on an ESP32 or ESP8266 | Add the [library](arduino.md) |
| An instrument with an open interface: SCPI, HTTP, a Python package | Write a [plugin](#write-a-plugin) that prints JSON lines. Start from the [oscilloscope](../plugins/scpi-scope/scope.py) |
| A USB logic analyzer | Use the built-in sources if [sigrok supports it](https://sigrok.org/wiki/Supported_hardware). Otherwise write a plugin |
| Millions of samples or edges per second, or timing to the microsecond | Send [binary frames](#binary-frames) |

## Write a plugin

This creates a working plugin in Python and prints where it is:

```bash
cargo run -p bbench-ingest --bin bbench -- plugin new my-sensor
```

It appears in the app under **Connect**, without a restart. Edit `probe.py` to read
your hardware, and check it at any time:

```bash
cargo run -p bbench-ingest --bin bbench -- check my-sensor://demo
```

A plugin is a folder with a `plugin.json`:

```json
{
  "api": 1,
  "scheme": "my-sensor",
  "name": "My sensor",
  "about": "One line shown below the name.",
  "run": ["python3", "probe.py"],
  "target": { "label": "Address", "example": "192.168.1.60" },
  "options": [
    { "key": "rate", "label": "Readings per second", "default": "20" }
  ]
}
```

| Field | Meaning |
|---|---|
| `api` | Always 1 |
| `scheme` | Start of the address: `my-sensor://…`. Lowercase letters, digits and dashes |
| `run` | Program and arguments, in any language. A file in the plugin's folder is used first, then one installed on the computer |
| `speaks` | `lines` (default) or `frames` |
| `target` | The part after `://`. With an `example` and no `default`, it must be filled in |
| `options` | Fields of the form in the app. Each can have a `default`, `choices` and `help` |
| `scan` | `true` if the program can [search for devices](#search-for-devices) |
| `library` | Instead of `run`: a shared library, see [below](#binary-frames) |

The program is started in its folder with the address as its last argument, such as
`my-sensor://192.168.1.60?rate=20`. The characters `% & # +` in a value arrive
percent-encoded.

- Print only data to standard output.
- To report a failure, print the reason to standard error and exit. The app shows
  the last line of it and tries again.
- When standard input closes, release the hardware and exit. After half a second
  the program is stopped.

Plugins are searched for in `BBENCH_PLUGIN_DIR`, in a `plugins` folder next to
`baudbench`, and in:

| System | Folder |
|---|---|
| macOS | `~/Library/Application Support/BaudBench/plugins` |
| Linux | `~/.local/share/baudbench/plugins` |
| Windows | `%APPDATA%\BaudBench\plugins` |

**A plugin runs with all your permissions, so install only those you trust.** It is
not started until you connect to it or search with it. Recordings contain the
address, so never make a password or an API key an option: read it from a file or
the environment instead.

## JSON lines

One JSON object per line. The first one introduces the source:

```json
{"hello": {"name": "Motor rig", "firmware": "1.0", "streams": [
  {"kind": "analog", "name": "SPEED", "unit": "rpm", "min": 0, "max": 6000},
  {"kind": "logic", "name": "io", "lines": ["nRST", "READY"]},
  {"kind": "uart", "name": "console", "baud": 115200},
  {"kind": "can", "name": "bus", "bitrate": 500000}]}}
```

It is shown on several lines here, but must be sent as one. Then the data:

| Line | Meaning |
|---|---|
| `{"stream": "SPEED", "value": 1500}` | A reading. It is drawn once the next one arrives, because it holds until then |
| `{"stream": "SPEED", "values": [1, 2, 3], "period": 0.001}` | Evenly spaced samples, `period` in seconds |
| `{"stream": "io", "state": 3}` | Levels, first line in the lowest bit. Repeat it about 20 times a second: silence reads as "unknown" |
| `{"stream": "console", "text": "boot\n"}` | Text. Use `"hex": "ff00"` for bytes |
| `{"stream": "bus", "id": 291, "hex": "DE AD 01"}` | A CAN message. See [below](#can-messages) |
| `{"stream": "bus", "error": "ack"}` | An error on the CAN bus: `stuff`, `form`, `ack`, `bit`, `crc` or `other` |
| `{"stream": "SPEED", "lost": 12}` | Data is missing since the last line of this stream |
| `{"log": "sensor 2 not found", "level": "warning"}` | A message about the source itself: `error`, `warning` or `info` |

`min` and `max` set the resolution, which is 65,536 steps. Values outside are shown
clipped, with a warning. Volts (`"V"`) are also watched for sags and overshoots.

If batches of `values` follow each other without a pause, add `"continuous": true`
to that stream. Otherwise each batch is a capture of its own, as on an oscilloscope.

### CAN messages

`id` is a decimal number, as JSON has no other. Add `"extended": true` for a 29-bit identifier, which
is assumed above 2047. `"remote": 8` instead of `hex` is a request for 8 bytes.

For CAN FD, add `"fd": true`, or `"brs": true` if the data part was sent faster. Its speed is
`"data_bitrate"` in the hello. `"t"` is the start of the message.

### Time

Without anything else, data is timed when it arrives, which is good to a few
milliseconds. If your source has a clock, send it:

- Add `"clock_hz": 1000000` and the current time `"t"` to the hello.
- Add `"t"`, in ticks of that clock, to every line. For `values` and `text` it is the
  time of the first one.
- `{"stream": "io", "edges": [[1000, 3], [1010, 1]]}` then sends exact edges, as pairs
  of time and state.

A 32-bit counter such as `micros()` may wrap around. If the time jumps back
otherwise, the source has restarted.

The spacing is then as exact as the clock. Its position against other sources is
still only as good as the link delay, but **Align** in the app corrects that when two
sources watch the same net.

### Over a serial port or the network

```
serial:///dev/ttyUSB0?speaks=lines&baud=115200
tcp://192.168.1.50:7373?speaks=lines
```

BaudBench sends `{"do":"hello"}` when it connects. Answer it with the hello, or
repeat the hello every few seconds.

### Receiving commands

With `"writable": true` in the hello, text typed in the app arrives on standard input
or over the link:

```json
{"do": "write", "stream": "console", "text": "help\r"}
{"do": "baud", "stream": "console", "baud": 9600}
```

## Search for devices

With `"scan": true`, the program is also started with `--scan` instead of an address.
It prints one line per device and exits within 10 seconds:

```json
{"target": "usb:1.5", "label": "8 channel analyzer"}
```

## Binary frames

The [wire format](wire-spec.md) is what BaudBench's own firmware uses. It carries far
more data, and a source that answers clock requests lines up to microseconds with the
others.

- **Rust:** the crates in [`fw/`](../fw) do the framing, clock sync and loss accounting,
  also in a desktop program. The [sigrok source](../host/probe-sigrok-sidecar/src/main.rs)
  is an example of about 200 lines.
- **C and C++:** [`bbench_protocol.h`](../protocol/c/bbench_protocol.h) has no
  dependencies.
- **On a microcontroller:** see [porting](porting.md). A new kind of sensor is an
  `AdcChannel::sensor("TORQUE", "Nm", …)`, or your own `CaptureCore`.

A program sends frames over standard output with `"speaks": "frames"`. A shared library
exports the functions in [`plugin.rs`](../protocol/src/plugin.rs) instead; choose that
only if the vendor's SDK demands it, because a crash in it takes BaudBench down.

## Check it

`bbench check <address>` works for plugins, firmware and any other source. It listens
for 5 seconds, or as many as you give it, and reports what breaks the contract: a clock
that runs at another rate than announced, frames that are missing or damaged, time that
jumps back, data for a stream that was never announced.

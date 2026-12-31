# Debug a running sketch

The [BaudBench library](../fw/arduino/BaudBench) puts what your code is doing on the
timeline: variables, states, how long a block takes, and log lines. One switch removes
all of it for a release.

A probe sees the pins from outside; the library sees the code from inside. Connect both
at once and they share one clock.

> [!NOTE]
> It is for the ESP32 and ESP8266, and has not run on a real board yet. It is tested on a
> computer, against stand-ins for the network and the ESP32's tasks.

## Start

Copy the folder into your Arduino libraries, here on a Mac:

```bash
cp -R fw/arduino/BaudBench ~/Documents/Arduino/libraries/
```

Then add it to your sketch, or open **File > Examples > BaudBench > LiveDebug**:

```cpp
#define BAUDBENCH_DEBUG 1
#include <BaudBench.h>

void setup() {
  WiFi.begin(SSID, PASSWORD);
  BB_BEGIN_WIFI("Motor controller");  // after WiFi.begin
}

void loop() {
  BB_SCOPE("control loop");
  BB_VALUE("speed", rpm, 0, 6000, "rpm");
  BB_STATE("motor on", running);
  if (stalled) BB_LOG("stalled at %d rpm", rpm);
  BB_LOOP();
}
```

In BaudBench, connect to `tcp://<address of the board>:7373`.

| Macro | Shows |
|---|---|
| `BB_VALUE(name, value, min, max, unit)` | A number as a trace. The unit is optional |
| `BB_STATE(name, on)` | On or off, as a logic line |
| `BB_SCOPE(name)` | High until the enclosing block ends, so its width is the time taken |
| `BB_LOG(format, ...)` | A console line, with `printf` formatting. Up to 199 characters |
| `BB_LOOP()` | Nothing: it sends what is waiting. Call it in `loop()` |

- **Names are string literals.** The same name anywhere is the same lane. There is room
  for 23 of them, fewer if they are long. The app says so if some did not fit.
- **A value needs its range,** which sets the resolution: 65,536 steps. Values outside
  are clipped, and the app says so. Large ranges are shown in thousands, as in `250 kB`.
- **A value in `V` is watched like a power rail,** so BaudBench reports sags and rails
  that switch off. Leave the unit out if that makes no sense for yours.
- **The reset reason** is logged at every start.
- **Not in interrupts.** Set a flag there and report it from `loop()`.

### Over a cable

```cpp
Serial.begin(921600);
BB_BEGIN("Motor controller", Serial);
```

Connect to `serial:///dev/cu.usbserial-10?baud=921600`. The library stays silent until
BaudBench speaks to it. From then on it reads everything that arrives on that port. Your
own `Serial.print` still works, but is skipped, so use `BB_LOG` instead.

### Another network library

`BB_BEGIN_TCP(EthernetServer, EthernetClient, "Motor controller", 7373)` takes the types
of any library that works like `WiFiServer` and `WiFiClient`. This is untested.

## Switch it off for a release

Set `BAUDBENCH_DEBUG` to `0`, or delete the line. No code, names, memory or open port of
the library are left: on an ESP8266 the program is as large as one that never had it.

- **Arguments disappear as well.** `BB_VALUE("t", readSensor(), 0, 50)` no longer reads
  the sensor. Never put work your sketch needs inside a macro.
- **With several `.cpp` files,** a `#define` in the sketch reaches only the sketch. Use a
  build flag for all of them: `-DBAUDBENCH_DEBUG=1`.

## What it costs

- **It never waits for the link in your code.** A call copies a few bytes into a buffer.
  The ESP32 sends from a task of its own; the ESP8266 sends in `BB_LOOP()`, and only as
  much as fits at that moment.
- **When the buffer is full, the oldest data goes** and the hole is marked in the app.
  Repeating an unchanged value or state takes no space.
- **Memory while it is on:** about 8 KB on an ESP8266 and 25 KB on an ESP32. Change it with
  the build flags `BAUDBENCH_BUFFER` (bytes) and `BAUDBENCH_CHANNELS`.
- **It shares the processor and the radio** with your sketch, so it does change timing a
  little. The cost per call has not been measured on a board yet.
- **A crash takes the last moments with it,** because they were still in the buffer. For
  crashes and brownouts, watch the reset line and the rail with a probe as well.

## Keep it on a network you trust

While it is on, anyone who can reach the board can read this data. There is no password
and no encryption. It only sends: it accepts requests for its description and its time,
and no others. One host is served at a time, and the newest one wins.

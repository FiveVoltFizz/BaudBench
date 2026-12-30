# Porting to another microcontroller

A target crate picks pins and moves data from hardware into rings. Framing, clock
sync, loss accounting and the manifest are already done.

[`fw/targets/rp2040`](../fw/targets/rp2040) is the example to copy: it needs only
stock Rust. [`fw/targets/esp32s3`](../fw/targets/esp32s3) shows a dual-core chip
and a network link.

## Pieces

| Crate | You supply |
|---|---|
| `core-uart` | Bytes and the time the last one ended |
| `core-gpio` | `(time, port state)` for every change, or packed samples from DMA |
| `core-adc` | Blocks of interleaved conversions and the time of the first |
| `net-usb` | An `embassy-usb` driver |
| `net-tcp` | Any `embedded-io-async` reader and writer: a socket, or a USB serial port. `serve_cable_first` shares the probe between both |

They need no heap and no compare-and-swap, so Cortex-M0+ works.

```rust
let bench = RefCell::new(Bench::new(info, (uarts, logic, rails)));
bbench_net_usb::serve(&bench, tx, sender, receiver, Delay, now, |command| { /* set baud */ }).await
```

A sensor that is not a voltage is an `AdcChannel::sensor`, with its own unit. For
anything else, implement `CaptureCore` and add it to the tuple. If a few hundred
readings per second are enough, [JSON lines](plugins.md#json-lines) need no port at all.

## Rules

1. **One clock.** Every timestamp comes from the same free-running counter, at
   1 MHz or faster, extended to 64 bits. `clock` in `serve` must read it too.
2. **Timestamp in the interrupt**, or derive the time from a DMA position.
   Reading the clock later in a task adds the scheduler's delay to the data.
3. **Report every loss.** The rings count what does not fit. For losses the
   hardware reports, call `add_lost` on the producer before pushing the next item.
4. **Stay passive.** Configure capture pins as inputs and leave TX unassigned.
   Set the `CAN_TX` flag only in a build that is meant to drive the board.
5. **Set `latency_ticks`** on `GpioCore` to the longest time between an edge and
   its appearance in the ring. Otherwise "still low" may be reported for a moment
   when an edge was already waiting.

## STM32

There is no STM32 target yet. `embassy-stm32` supplies everything needed:

- **Clock:** a 32-bit timer (TIM2 or TIM5) at 1 MHz or more, extended in its
  overflow interrupt.
- **Logic:** a timer update event triggers DMA from `GPIOx_IDR` into a circular
  buffer. The half and full interrupts hand each half to `PackedSampler`. On most
  families the DMA controller must be able to reach the GPIO bus, so check its
  request table first (on F4 that means DMA2).
- **Rails:** ADC scan mode with circular DMA, triggered by a second timer.
- **UART:** DMA with the idle-line interrupt. The last byte ended one character
  time before the interrupt.
- **Link:** `embassy-usb` over OTG FS. On chips with an Ethernet MAC, `embassy-net`
  sockets and `net-tcp`.

## Checking a port

```bash
cargo run -p bbench-ingest --bin bbench -- capture 10 port.bbench serial:///dev/ttyACM0
```

```bash
cargo run -p bbench-ingest --bin bbench -- report port.bbench
```

Then feed a signal generator into a logic line and compare the edge count and
rate, and wire two probes to one net: once both are synchronised their edges
should agree to within the uncertainty shown for each.

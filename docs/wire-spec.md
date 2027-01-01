# Wire format, version 1

Every source speaks this format to the host: microcontrollers over USB, TCP or
UDP, the sigrok worker over a pipe, and plugins through a C function table.
[`protocol/`](../protocol) is the reference implementation,
[`bbench_protocol.h`](../protocol/c/bbench_protocol.h) the C version, and
[`v1.json`](../protocol/vectors/v1.json) holds test vectors for any other one.

All integers are little endian.

## Framing

```
COBS( header[16] | payload[len] | crc16 ) 0x00
```

- CRC-16/CCITT-FALSE over header and payload: polynomial `0x1021`, initial value
  `0xFFFF`, no reflection, no final XOR. `"123456789"` gives `0x29B1`.
- COBS removes zero bytes, so `0x00` only ever ends a frame. A receiver that
  joins mid-stream drops everything up to the first zero.
- The payload is at most 1024 bytes.
- On TCP and USB, frames are a byte stream. On UDP a datagram carries whole frames.

## Header

| Offset | Field | Type | Meaning |
|---:|---|---|---|
| 0 | magic | u8 | `0xC1`. The low nibble is the header version |
| 1 | type | u8 | See below. Skip unknown types |
| 2 | channel | u8 | Stream id from HELLO |
| 3 | flags | u8 | Depends on the type |
| 4 | seq | u16 | Counts every frame from the device. A jump means frames were lost in transit |
| 6 | len | u16 | Payload length |
| 8 | ticks | u64 | Device clock, at the rate given in HELLO |

## Device to host

### `0x01` HELLO

Sent on connect, on request and every 2 s, so a listener can join at any time.

| Field | Type | Meaning |
|---|---|---|
| minor | u8 | 0 |
| flags | u8 | 1: ticks are already host session nanoseconds. 2: the probe can transmit on a UART. 4: it takes NET_CONFIG on a cable |
| streams | u8 | Number of records below |
| reserved | u8 | 0 |
| tick_hz | u32 | Clock rate |
| boot_id | u32 | New on every boot, which tells a reboot from a reconnect |
| uid | u8[8] | Hardware id |
| name, firmware | str8 each | A length byte, then UTF-8 |

Each stream record starts with its length (u16, not counting itself), then
`id u8, kind u8, name str8` and:

| Kind | Fields |
|---|---|
| 1 UART | `baud u32` |
| 2 GPIO | `lines u8` (1 to 32), then one str8 name per line, lowest bit first |
| 3 ADC | `unit u8` (0 V, 1 A, 2 °C, 255 other), `bits u8`, `scale_nano i32`, `offset_micro i32`, optional `symbol str8` to print after values, such as `rpm` |

| 4 CAN | `bitrate u32`, `data_bitrate u32` in bits per second. The second is the speed of the data part of CAN FD messages, 0 if it does not change |

An ADC value is `raw * scale_nano / 1e9 + offset_micro / 1e6`. Skip records of an
unknown kind by their length, and ignore extra bytes at the end of a known one.

### `0x02` SYNC

`host_token u64, rx_ticks u64`. Flag 1 marks a reply to SYNC_REQ: the token is
echoed, `rx_ticks` is when the request arrived, and the header's `ticks` must be
read immediately before the reply is encoded.

### `0x03` GAP

`reason u8, reserved u8[3], lost u32, start_ticks u64`. Nothing is known about
this channel between `start_ticks` and the header's `ticks`. `lost` counts bytes,
edges, samples or CAN messages, 0 if unknown.

| Reason | |
|---:|---|
| 1 | Capture ring overflowed because the link could not keep up |
| 2 | Hardware FIFO or DMA overran |
| 3 | Frames lost in transit. Added by the host when `seq` jumps |
| 4 | Capture was stopped |

A probe must send a GAP for anything it drops. The host shows data without one as
continuous.

### `0x10` UART

`span_ticks u32`, then the bytes. The header's `ticks` is the start bit of the
first byte and the span runs to the stop bit of the last. Flags: 1 framing error,
2 parity error, 4 overrun, 8 break, 16 sent by the probe itself.

### `0x11` EDGES

`width_bytes u8, reserved u8, count u16, initial u32`, then `count` entries of
`delta_ticks` (unsigned LEB128, since the previous entry) and the new state in
`width_bytes` bytes. `initial` is the port state at the header's `ticks`.

Zero entries mean "still in this state". Send one at least every 50 ms, otherwise
the host cannot tell an idle bus from a dead probe.

### `0x12` ADC

`period_q8 u32`, then u16 samples. Sample `i` was taken at
`ticks + i * period_q8 / 256`.

### `0x13` LOG

`level u8` (1 is an error), then UTF-8 text from the probe about itself.

### `0x14` NET_STATUS

`state u8, reserved u8, port u16, ip u8[4]`. Sent on change and every second by
probes that can join a network. States: 0 not set up, 1 joining, 2 online,
3 failed and retrying. The network's name is not included, because recordings are
shared.

### `0x15` CAN

Messages seen on a CAN bus, one after the other until the payload ends:

| Field | Type | Meaning |
|---|---|---|
| delta_ticks | unsigned LEB128 | Since the previous message. For the first one, since the header's `ticks` |
| flags | u8 | See below |
| len | u8 | Data bytes, 0 to 8, or up to 64 with CAN FD |
| id | u32 | Identifier |
| data | `len` bytes | Left out for remote requests and errors |

The time is the **start** of the message. A controller that reports the end has to
subtract the length on the wire, stuff bits included: see `wire_bits` in
[`can.rs`](../protocol/src/can.rs) or `wireBits` in
[`probe.cpp`](../fw/targets/tc375/probe.cpp).

Flags: 1 extended (29-bit) identifier, 2 remote request, where `len` is what it asks for,
4 CAN FD, 8 the data part was sent at `data_bitrate`, 16 the sender is error passive,
32 an error on the bus instead of a message. An error has `len` 0, and `id` says what was wrong:
1 stuffing, 2 form, 3 no acknowledgement, 4 recessive bit, 5 dominant bit, 6 CRC, 7 anything else.

## Host to device

| Type | Payload |
|---|---|
| `0x20` HELLO_REQ | none |
| `0x21` SYNC_REQ | `host_token u64` |
| `0x22` CAPTURE | `on u8` |
| `0x23` UART_CONFIG | `baud u32`, for `channel`: a UART, or the bit rate of a CAN bus. The probe answers with a new HELLO |
| `0x24` UART_WRITE | Bytes to send on `channel`. Ignored unless HELLO sets flag 2 |
| `0x25` NET_CONFIG | `ssid str8, password str8`. An empty name forgets the network. Ignored unless HELLO sets flag 4, and always on a network link. The probe may restart |

## Clocks

The host sends SYNC_REQ regularly and gets four times: request sent and received,
reply sent and received. The offset is trustworthy only when the round trip was
short, so the fastest exchanges in a sliding window decide, weighted towards the
quickest. Their slope gives the drift.

Data is stored in device time and converted when read. A better estimate
therefore moves old data as well, and recordings keep the raw exchanges.

The displayed uncertainty is half the best round trip. It bounds the error if the
delay is entirely one-sided, which no exchange can detect.

A source that never answers SYNC is placed by its earliest arrivals. If it shares
a net with a synchronised probe, the app offers to align the two on it.

## Plugins

A plugin is a program that exchanges these frames over standard input and output, or
simpler JSON lines that the host turns into frames. See [plugins](plugins.md).

It can also be a shared library exporting
`const bb_plugin_api_t *bbench_plugin_v1(void)`: a version number and `open`, `read`, `write` and `close`.
It exchanges the same frames as a probe on a cable. See
[`plugin.rs`](../protocol/src/plugin.rs).

## Recordings

`.bbench` starts with `BBENCH\x01\n`, followed by records of
`kind u8, length u32, crc16 u16, body`. `.jsonl` holds the same records as text,
one per line. `bbench convert` goes both ways without loss. Received frames are
stored as they arrived, with the time the host read them.

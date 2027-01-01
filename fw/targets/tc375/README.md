# TC375 firmware

For the Hitex ShieldBuddy TC375. How to build, flash and wire it is in the
[setup guide](../../../docs/setup.md#shieldbuddy-tc375).

| File | Contents |
|---|---|
| `board.h` | Names, pins, dividers and speeds. The only file most people need to change |
| `rings.h` | How the three cores pass data on |
| `probe.cpp` | Turns it into frames for the app. Knows nothing of the chip, and is tested by `host/ingest-core/tests/tc375.rs` |
| `capture.cpp` | Everything that touches the chip, through Infineon's drivers |
| `bbench_protocol.h` | Generated, do not edit |

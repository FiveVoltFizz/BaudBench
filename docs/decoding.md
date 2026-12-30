# Decoding buses

BaudBench reads the data on a bus from its logic lines, live or in a recording, and
puts the bytes on the same timeline as everything else.

![An SPI flash ID read, with every byte under the clock edges it came from](images/decode.png)

| Bus | Lines | Settings |
|---|---|---|
| I²C | SCL, SDA | |
| SPI | Clock, MOSI and/or MISO, chip select if there is one | Mode 0 to 3 or automatic, 4 to 32 bits per word, bit order, chip select level |
| UART | One line per direction | Any baud rate or automatic, 5 to 9 data bits, parity, stop bits, bit order, inverted |
| Ethernet MDIO | MDC, MDIO | |
| Ethernet MII, one direction | Clock, data valid, four data lines | |

## Set one up

Buses are found by the names of their lines: `SCL` and `SDA`, or `FLASH_SCK`,
`FLASH_MOSI` and `FLASH_CS`. For a logic analyzer, give the channels those names when
you connect it, for example `D0=SCL,D1=SDA`.

For any other lines, press `D` to open the **Decode** tab, choose **Add a decoder**,
and pick the lines. Every change applies to the whole session at once, including what
was already captured.

Values show as hex, decimal, binary or ASCII, for each bus on its own or for all of
them above the **Bus data** list. Serial ports have the same choice: **Show as** turns
the console into a hex dump, and the timeline shows each byte.

## Read it

- Zoom in to see each byte, or double-click a transfer in **Bus data** to go there.
- Point at a byte to see it in every base at once.
- Double-click a byte to put the cursors around it and measure it.
- Filter **Bus data** by what a line says, such as `0x48`, `read` or `no device answered`.
- Tick **Bus data** above the console to mix transfers in with the log.

`bbench decode recording.bbench` prints the same list, for buses it can tell by name.
Add `dec`, `bin` or `ascii` for another format.

## What counts as a problem

| Bus | Reported |
|---|---|
| I²C | An address nobody acknowledged, refused data, a transfer that never ends |
| SPI | Bits left over when chip select is released, usually a wrong word size or mode |
| UART | Framing and parity errors, usually a wrong baud rate, and breaks |
| MDIO | A read no PHY answered |
| MII | Checksum errors, short frames |

Where data was lost, a transfer is marked as cut off. Bytes are never pieced
together across a gap.

## Limits

- **Sample at four times the bus clock or more.** At 24 MS/s that is SPI up to about
  6 MHz. The simulated and stand-in sources decode without errors at 4 MHz; no real
  hardware has been tried yet.
- **Ethernet is limited to MDIO and 10 Mbit/s MII.** 100 Mbit/s MII, RMII and
  RGMII run at 25 to 125 MHz, faster than any supported probe can stream. The signals on the
  cable itself are not logic levels and can't be captured by these probes at all. To see
  traffic at full speed, capture it on a computer with Wireshark.
- An automatic baud rate or SPI mode needs a little traffic first. Set it by hand if
  there are only a few bytes.
- Decoder settings are not saved with a recording yet.

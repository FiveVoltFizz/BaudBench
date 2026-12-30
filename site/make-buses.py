"""Turn a recording of the simulated board "Four buses at once" into the data behind the decoder on the front page.

    bbench convert buses.bbench /tmp/b.jsonl
    python3 site/make-buses.py /tmp/b.jsonl > site/buses.js

The bytes are decoded here from the edges. `bbench decode buses.bbench` must print the same ones.
"""

import json
import struct
import sys

LINES = "nRST PGOOD SCL SDA WIFI_EN nINT LED BOOT0 FLASH_SCK FLASH_MOSI FLASH_MISO FLASH_CS DBG_TX MDC MDIO".split()

edges = {n: [] for n in LINES}
for row in open(sys.argv[1]):
    o = json.loads(row)
    if o["rec"] != "frame" or o["src"] != 0:
        continue
    b = bytes.fromhex(o["raw"])
    kind, _, _, _, _, t = struct.unpack_from("<BBBHHQ", b, 1)
    p = b[16:]
    if kind != 0x11:
        continue
    width, _, count, state = struct.unpack_from("<BBHI", p)
    at, seen = 8, [(t, state)]
    for _ in range(count):
        d = shift = 0
        while True:
            x = p[at]
            at += 1
            d |= (x & 127) << shift
            shift += 7
            if x < 128:
                break
        t += d
        seen.append((t, int.from_bytes(p[at : at + width], "little")))
        at += width
    for when, state in seen:
        for i, n in enumerate(LINES):
            v = state >> i & 1
            if not edges[n] or edges[n][-1][1] != v:
                edges[n].append((when, v))


def level(n, t):
    return next(v for when, v in reversed(edges[n]) if when <= t)


def flips(n, to, a, b):
    return [t for t, v in edges[n] if v == to and a <= t <= b]


def number(bits):
    return int("".join(map(str, bits)), 2)


def bus(name, a, b, lines, lanes):
    """Times are in microseconds, from the start of the window."""
    us = lambda t: round(t - a, 1)
    return {
        "name": name,
        "span": us(b),
        "lines": [[n, [[0, level(n, a)]] + [[us(t), v] for t, v in edges[n] if a < t < b]] for n in lines],
        "lanes": [[n, [[us(s), us(e), *rest] for s, e, *rest in marks]] for n, marks in lanes],
    }


def spi():
    cs = flips("FLASH_CS", 0, 0, 1 << 62)[1]
    end = flips("FLASH_CS", 1, cs, 1 << 62)[0]
    up, down = flips("FLASH_SCK", 1, cs, end), flips("FLASH_SCK", 0, cs, end)
    half = down[0] - up[0]
    lanes = []
    for n in ("MOSI", "MISO"):
        at = range(0, len(up), 8)
        lanes.append((n, [(up[i] - half, down[i + 7], number(level("FLASH_" + n, t) for t in up[i : i + 8]), 8) for i in at]))
    return bus("SPI", cs - 60, end + 60, ["FLASH_CS", "FLASH_SCK", "FLASH_MOSI", "FLASH_MISO"], lanes)


def i2c():
    # Write the register number, start again, read two bytes.
    first = flips("SDA", 0, 0, 1 << 62)
    start = next(t for t in first if level("SCL", t))
    marks, t, end = [], start, start
    while True:
        up = flips("SCL", 1, t, 1 << 62)[:9]
        down = [flips("SCL", 0, u, 1 << 62)[0] for u in up]
        # A data change while the clock is high starts or stops a transfer.
        turn = [e for e, _ in edges["SDA"] if up[0] < e < down[0]]
        if turn:
            t = turn[0]
            if len([m for m in marks if len(m) > 4 and m[4] == "address"]) == 2:
                end = t
                break
            t = next(f for f in first if f >= t and level("SCL", f))
            continue
        bits = [level("SDA", u) for u in up]
        fresh = not marks or t in first and level("SCL", t)
        marks.append((up[0] - 2, down[7], number(bits[:7]) if fresh else number(bits[:8]), 7 if fresh else 8, "address" if fresh else "", bits[7] if fresh else 0))
        t = down[8]
    return bus("I²C", start - 25, end + 25, ["SCL", "SDA"], [("I²C", marks)])


def uart():
    bit = 1e6 / 19_200
    idle, at = 0, 0
    bursts = []
    for t in flips("DBG_TX", 0, 0, 1 << 62):
        if t < at:
            continue
        byte = number(level("DBG_TX", t + (k + 1.5) * bit) for k in reversed(range(8)))
        if not bursts or t - at > 20 * bit:
            bursts.append([])
        bursts[-1].append((t, round(t + 10 * bit), byte, 8))
        at = t + 9.5 * bit
    m = bursts[2]
    return bus("UART", m[0][0] - 120, m[-1][1] + 120, ["DBG_TX"], [("UART", m)])


def mdio():
    up = flips("MDC", 1, 0, 1 << 62)[:64]
    bits, half = [level("MDIO", t) for t in up], (up[1] - up[0]) // 2
    field = lambda a, b, what: (up[a] - half, up[b - 1] + half, number(bits[a:b]), b - a, what)
    assert bits[:36] == [1] * 32 + [0, 1, 1, 0]
    marks = [field(32, 36, "read"), field(36, 41, "PHY"), field(41, 46, "register"), field(48, 64, "")]
    return bus("Ethernet MDIO", up[28] - half, up[-1] + 4 * half, ["MDC", "MDIO"], [("MDIO", marks)])


print("// Made by make-buses.py from a recording of the simulated board \"Four buses at once\". Microseconds.")
print("window.BUSES = " + json.dumps([spi(), i2c(), uart(), mdio()], separators=(",", ":"), ensure_ascii=False) + ";")

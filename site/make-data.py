"""Turn a recording into the data behind the instrument on the front page.

    bbench convert fixtures/brownout-bootloop.bbench /tmp/b.jsonl
    python3 site/make-data.py /tmp/b.jsonl > site/trace.js
"""

import json
import re
import struct
import sys

LINES = ["nRST", "PGOOD", "SCL", "SDA", "WIFI_EN", "nINT", "LED", "BOOT0"]
RAILS = {8: "VBUS_5V", 9: "VDD_3V3"}
# In session seconds. Inside, every sample is kept.
CLOSE = (1.475, 1.56)

scale, rails, lines, console, old = {}, {c: [] for c in RAILS}, {n: [] for n in ("nRST", "WIFI_EN")}, [], None
for row in open(sys.argv[1]):
    o = json.loads(row)
    if o["rec"] != "frame" or o["src"] != 0:
        continue
    b = bytes.fromhex(o["raw"])
    kind, ch, _, _, _, t = struct.unpack_from("<BBBHHQ", b, 1)
    p = b[16:]
    if kind == 1 and not scale:
        at = 20
        for _ in range(2):
            at += 1 + p[at]
        for _ in range(p[2]):
            n = struct.unpack_from("<H", p, at)[0]
            r = p[at + 2 : at + 2 + n]
            if r[1] == 3:
                scale[r[0]] = struct.unpack_from("<ii", r, 3 + r[2] + 2)
            at += 2 + n
    elif kind == 0x12 and ch in RAILS:
        period = struct.unpack_from("<I", p)[0] / 256
        s, off = scale[ch]
        rails[ch] += [(t + i * period, v * s / 1e9 + off / 1e6) for i, (v,) in enumerate(struct.iter_unpack("<H", p[4:]))]
    elif kind == 0x11:
        width, _, count, state = struct.unpack_from("<BBHI", p)
        at, now, edges = 8, t, [(t, state)]
        for _ in range(count):
            d = shift = 0
            while True:
                x = p[at]
                at += 1
                d |= (x & 127) << shift
                shift += 7
                if x < 128:
                    break
            now += d
            edges.append((now, int.from_bytes(p[at : at + width], "little")))
            at += width
        for when, state in edges:
            for n, seen in lines.items():
                v = state >> LINES.index(n) & 1
                if not seen or seen[-1][1] != v:
                    seen.append((when, v))
    elif kind == 0x10 and ch == 0:
        text = re.sub(r"\x1b\[[\d;]*m", "", p[4:].decode("utf-8", "replace")).strip()
        console.append((t, struct.unpack_from("<I", p)[0], text))

# Session time, from two resets that `bbench report` places at these moments.
falls = [t for t, v in lines["nRST"] if not v and t > lines["nRST"][1][0]]
(a, b), (sa, sb) = (falls[0], falls[2]), (1.490414, 4.210406)
rate = (sb - sa) / (b - a)
at = lambda t: round(sa + (t - a) * rate, 6)


def thin(samples):
    """Lowest and highest of every stretch, so that no dip is lost."""
    samples = [(at(t), round(v, 3)) for t, v in samples]
    out, block = [], []
    for s in samples + [None]:
        if s and not CLOSE[0] < s[0] < CLOSE[1] and len(block) < 60:
            block.append(s)
            continue
        if block:
            out += sorted({min(block, key=lambda x: x[1]), max(block, key=lambda x: x[1])})
        block = []
        if s:
            out.append(s)
    return out


print("// Made by make-data.py from fixtures/brownout-bootloop.bbench. [seconds, value]")
print("window.TRACE = " + json.dumps({
    "rails": {n: thin(rails[c]) for c, n in RAILS.items()},
    "lines": {n: [(at(t), v) for t, v in e] for n, e in lines.items()},
    "console": [(at(t), round(span * rate, 6), text) for t, span, text in console],
}, separators=(",", ":"), ensure_ascii=False) + ";")

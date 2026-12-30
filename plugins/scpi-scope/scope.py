"""Streams what a Rigol oscilloscope shows on its screen, over its SCPI port.

It only reads. Timebase, trigger and run/stop stay as they are set on the scope.
Each capture appears where it arrived, with the scope's own sample spacing inside
it and nothing in between, because the scope saw nothing in between.

Channels are read one after the other. While the scope is running, two of them may
come from successive triggers; stop it, or use single shot, to compare them closely.

For another brand, change `read_channel`. The rest is the same everywhere.
"""

import json
import socket
import sys
import time
from urllib.parse import parse_qs, urlsplit


def send(**message):
    print(json.dumps(message, ensure_ascii=False), flush=True)


class Scope:
    def __init__(self, host, port):
        self.socket = socket.create_connection((host, port), timeout=5)
        self.file = self.socket.makefile("rb")

    def write(self, command):
        self.socket.sendall(command.encode() + b"\n")

    def ask(self, command):
        self.write(command)
        return self.file.readline().decode(errors="replace").strip()

    def ask_block(self, command):
        """An IEEE 488.2 block: '#', the number of digits, the length, the bytes."""
        self.write(command)
        head = self.file.read(2)
        if len(head) < 2 or head[:1] != b"#":
            raise OSError(f"unexpected answer to {command}: {head!r}")
        size = int(self.file.read(int(head[1:])))
        data = self.file.read(size)
        if len(data) < size:
            raise OSError("the scope closed the connection")
        self.file.readline()
        return data

    def read_channel(self, n):
        """Returns the raw bytes, the volts and the seconds between samples."""
        self.write(f":WAV:SOUR CHAN{n}")
        self.write(":WAV:MODE NORM")
        self.write(":WAV:FORM BYTE")
        p = [float(x) for x in self.ask(":WAV:PRE?").split(",")]
        period, y_step, y_origin, y_reference = p[4], p[7], p[8], p[9]
        raw = self.ask_block(":WAV:DATA?")
        return raw, [round((b - y_origin - y_reference) * y_step, 6) for b in raw], period


def main():
    address = urlsplit(sys.argv[-1])
    options = {key: values[0] for key, values in parse_qs(address.query).items()}
    channels = {n: options[f"ch{n}"] for n in range(1, 5) if f"ch{n}" in options}
    if not address.hostname:
        sys.exit("enter the address of the scope, for example 192.168.1.60:5555")
    if not channels:
        sys.exit("name at least one channel, for example ch1=VDD")
    limit = float(options.get("range", 50))

    scope = Scope(address.hostname, address.port or 5555)
    maker, model, _serial, version = (scope.ask("*IDN?").split(",") + [""] * 4)[:4]
    if not maker.upper().startswith("RIGOL"):
        sys.exit(f"this is a {maker} {model}, and only Rigol scopes are supported so far")
    send(
        hello={
            "name": f"Rigol {model}",
            "firmware": version,
            "streams": [
                {"kind": "analog", "name": name, "unit": "V", "min": -limit, "max": limit}
                for name in channels.values()
            ],
        }
    )

    last = {}
    while True:
        for n, name in channels.items():
            raw, volts, period = scope.read_channel(n)
            # A stopped scope returns the same picture again. That is not a new capture.
            if raw and raw != last.get(n):
                last[n] = raw
                send(stream=name, values=volts, period=period)
        time.sleep(0.02)


try:
    main()
except OSError as e:
    sys.exit(f"cannot read the scope: {e}")

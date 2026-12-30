"""A BaudBench plugin. It prints one JSON object per line, first a hello.

Try it on its own:  python3 probe.py 'template://demo?rate=5'
Check it:           bbench check 'template://demo'
"""

import json
import math
import sys
import time
from urllib.parse import parse_qs, urlsplit


def send(**message):
    print(json.dumps(message, ensure_ascii=False), flush=True)


# The address arrives as the last argument.
address = urlsplit(sys.argv[-1])
options = {key: values[0] for key, values in parse_qs(address.query).items()}
rate = float(options.get("rate", 20))
if rate <= 0:
    sys.exit("rate must be above 0")  # shown to the user in the app

# Open your hardware here, for example the device named in address.netloc.

send(
    hello={
        "name": f"My instrument ({address.netloc})",
        "firmware": "1.0",
        "streams": [
            {"kind": "analog", "name": "FAN", "unit": "rpm", "min": 0, "max": 6000},
            {"kind": "logic", "name": "status", "lines": ["ALARM", "DOOR"]},
            {"kind": "uart", "name": "events"},
        ],
    }
)

alarm = None
while True:
    now = time.time()
    # Read your hardware here.
    fan = 3000 + 1500 * math.sin(now)

    send(stream="FAN", value=fan)
    if alarm != (fan > 4000):
        alarm = fan > 4000
        send(stream="events", text="alarm on\n" if alarm else "alarm off\n")
    # Repeat a state even if it did not change: silence reads as "unknown".
    send(stream="status", state=0b01 if alarm else 0b00)
    time.sleep(1 / rate)

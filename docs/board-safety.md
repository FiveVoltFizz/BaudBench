# Board safety

These boards are not test instruments. Their inputs go straight to a chip that
survives 3.3 V, and their ground is your computer's ground.

## Before connecting

1. **Connect ground first and remove it last.** Without it, the return current
   flows through a signal pin.
2. **Never probe mains-referenced circuits.** That includes the primary side of a
   power supply, and offline LED drivers and motor drives. USB ground is earth on
   most desktops, so the clip becomes a short circuit. Use an isolated supply and
   a USB isolator, or proper instruments.
3. **Measure the net with a multimeter** before attaching a probe pin to it.

## Limits

| Input | Absolute limit | Use it for |
|---|---|---|
| Logic and UART pins | 0 to 3.3 V | 3.3 V logic. 1.8 V needs a level shifter |
| Rail pins on RP2040 / RP2350 | 0 to 3.3 V at the pin | Up to 6.6 V through 10k/10k |
| Rail pins on ESP32-S3 | 0 to 3.3 V at the pin, linear to about 2.9 V | Up to 5.8 V through 10k/10k |

1.8 V logic is not reliable directly: these chips may need more than 2 V to read
a high level. A 74LVC2T45 or a similar translator fixes that. RS-232 swings to
±12 V and destroys the pin; use a MAX3232.

## Protection worth building

- **Logic and UART:** 470 Ω in series close to the probe pin. It limits current
  when a level is wrong or one side is unpowered, and still passes 1 MHz edges.
- **Rails:** a divider sized so the highest possible voltage stays under the pin
  limit, 100 nF from pin to ground, and a Schottky pair such as BAT54S to 3.3 V and
  ground. For a 12 V rail use 47k/10k, and change the values in `board.rs`.
- **Both:** keep leads under 15 cm, with a ground wire next to every fast signal.

With 100 nF behind 10k/10k the filter corner is near 320 Hz, so short sags look
shallower than they are. To see a sag of a few hundred microseconds use 10 nF.

## Unpowered boards

A probe that is powered while the target is not can feed it through its input
pins. The firmware only enables weak pull-downs and never drives a capture pin.
Series resistors take care of the rest.

RP2350 up to stepping A2 can hold an input near 2 V while the internal pull-down
is on (erratum E9), so that firmware leaves the inputs floating. Ground the ones
you do not use.

## What the probe does to the board

Nothing, by design: the app shows a transmit box only for sources that say they
can send, and the firmware here has no TX pin assigned. A plain USB-UART adapter
does have one. Leave its TX wire off unless you mean to type at the board.

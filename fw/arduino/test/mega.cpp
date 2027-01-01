// The Mega firmware without its chip, for host/ingest-core/tests/mega.rs. Known signals
// go in where the interrupts would put them, at the times the timer would give.
#include "../MegaProbe/probe.h"
#include <Arduino.h>
#include <math.h>
#include <signal.h>
#include <string.h>

EspClass ESP;
static uint64_t started;
// Starts shortly before it wraps, and runs 0.4 % fast, like a poor resonator.
static uint64_t real() { return 0xFFFFFFFFull - 2 * TICK_HZ + (uint64_t)((double)(micros64() - started) * 2.008); }
// A busy computer may stop this program for a while. The chip's clock then stands still too:
// it advances by at most `most` in one pass of the main loop, and catches up over the next ones.
static uint64_t shown, most = TICK_HZ / 1000;
static uint64_t ticks64() {
    const uint64_t t = real();
    return t < shown + most ? t : shown + most;
}
static uint32_t pretend;
static bool pretending = false;
uint32_t stamp() { return ticks(); }
uint32_t ticks() { return pretending ? pretend : (uint32_t)ticks64(); }

static Probe probe;
void setUartBaud(uint8_t port, uint32_t baud) { probe.uarts[port].setCharTicks(10 * TICK_HZ / baud); }

struct Socket : Link {
    WiFiServer server{0};
    WiFiClient client;
    int room;
    explicit Socket(int room) : room(room) {}
    bool connected() override { return client.connected(); }
    int read(uint8_t *to, int most) override { return client.available() ? client.read(to, most) : 0; }
    int write(const uint8_t *from, int n) override {
        if (!client.connected() || client.availableForWrite() <= 0) return 0;
        return (int)client.write(from, n < room ? n : room);
    }
    bool idle() override { return true; }
    bool accept() {
        WiFiClient c = server.accept();
        if (!c) return false;
        client.stop();
        client = c;
        return true;
    }
};
struct Nothing : Link {
    bool connected() override { return false; }
    int read(uint8_t *, int) override { return 0; }
    int write(const uint8_t *, int) override { return 0; }
    bool idle() override { return true; }
};

int main(int, char **argv) {
    signal(SIGPIPE, SIG_IGN);
    started = micros64();
    shown = real();
    const bool onCable = !strcmp(argv[1], "cable"), flood = !strcmp(argv[1], "flood");
    if (flood) most = 60ull * TICK_HZ; // here it has to overflow
    static Socket s(onCable ? 63 : 2048);
    static Nothing none;
    const uint8_t id[8] = {1, 2, 3, 4, 5, 6, 7, 8};
    probe.begin(42, id, onCable ? (Link *)&s : &none, onCable ? (Link *)&none : &s);
    const uint8_t ip[4] = {192, 0, 2, 7};
    probe.setNetwork(BB_NET_ONLINE, ip);
    for (uint8_t i = 0; i < PORTS; i++) setUartBaud(i, UART_BAUD);
    s.server.begin();

    uint64_t line = ticks64(), conversion = line, byte = line, stuck = 0;
    probe.analog.at = (uint32_t)conversion;
    uint64_t turn = 0, sent = 0;
    const char text[] = "Hello from the board\r\n";
    while (micros64() - started < 60000000) {
        if (s.accept() && !onCable) probe.accepted();
        const uint64_t t = shown = ticks64();
        // In the order the interrupts would run.
        for (;;) {
            uint64_t first = line < conversion ? line : conversion;
            if (byte < first) first = byte;
            if (first > t) break;
            pretending = true;
            pretend = (uint32_t)first;
            const double at = (double)first / TICK_HZ;
            if (first == line) {
                // D0 runs at 50 Hz, D1 is its inverse, D7 stays high. In a flood D2 never rests.
                const bool on = fmod(at, 0.02) < 0.01;
                probe.edges.sample((uint8_t)(0x80 | (on ? 1 : 2) | (flood && line / 100 % 2 ? 4 : 0)));
                line += 100;
            } else if (first == conversion) {
                // Input k rests at k / 16 of the range; the last one is a sine.
                const int k = (int)(turn++ % CH);
                probe.analog.add((uint16_t)(k == 15 ? 512 + 500 * sin(at * 2 * M_PI * 5) : k * 64));
                conversion += CONVERSION_TICKS;
            } else {
                // A line every 100 ms, back to back at the configured speed.
                const uint8_t i = (uint8_t)(sent % (sizeof text - 1));
                probe.uarts[0].receive((uint8_t)text[i], 0, pretend);
                sent++;
                byte += i == sizeof text - 2 ? 200000 : probe.uarts[0].charTicks;
            }
            pretending = false;
        }
        // In a flood the main loop is held up for half a second now and then.
        if (flood && t > stuck) {
            stuck = t + 2 * TICK_HZ;
            usleep(500000);
        }
        probe.run();
        if (real() < shown + most) usleep(50); // no rest while it is behind
    }
}

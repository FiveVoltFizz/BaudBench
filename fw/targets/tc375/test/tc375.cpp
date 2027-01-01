// The TC375 firmware without its chip, for host/ingest-core/tests/tc375.rs. Known signals go
// in where cores 1 and 2 would put them, at the times the timer would give.
#include "../probe.h"
#include <Arduino.h>
#include <math.h>
#include <pthread.h>
#include <signal.h>
#include <string.h>

EspClass ESP;
static uint64_t started;
// Starts shortly before it wraps, and runs 0.01 % fast.
static uint64_t real() { return 0xFFFFFFFFull - 2ull * TICK_HZ + (uint64_t)((double)(micros64() - started) * 100.01); }
// A busy computer may stop this program for a while. The chip's clock then stands still too:
// it advances by at most `most` in one pass of the main loop, and catches up over the next ones.
static uint64_t shown, most = TICK_HZ / 1000;
static uint64_t ticks64() {
    const uint64_t t = real();
    return t < shown + most ? t : shown + most;
}
uint32_t ticks() { return (uint32_t)ticks64(); }
void setUartBaud(uint8_t, uint32_t) {}
static uint32_t bitrate = CAN_BITRATE;
void setCanBitrate(uint32_t b) { bitrate = b; }

static Probe probe;

// Two threads, like two cores, and a reader that is often too slow: what arrives has to be in
// order, and together with what is reported lost it has to be complete.
static UartRing shared;
static const uint32_t MANY = 3000000;
static void *writer(void *) {
    for (uint32_t i = 0; i < MANY; i++) shared.receive((uint8_t)i, 0, i);
    while (shared.lost) shared.receive(0, 1, 0);
    return nullptr;
}
static int checkRing() {
    pthread_t w;
    pthread_create(&w, nullptr, writer, nullptr);
    uint32_t next = 0, lost = 0;
    while (next < MANY) {
        if (!shared.ring.count()) continue;
        const Byte b = shared.ring[0];
        shared.ring.drop(1);
        if (b.flags) break;
        lost += b.lost;
        if (b.lost == 0xFFFF) next = b.t < next ? next : b.t; // as far as it can count
        else next += b.lost;
        if (b.t != next || b.data != (uint8_t)next) return 1;
        next++;
        if (next % 5000 == 0) usleep(50);
    }
    if (next < MANY / 2) return 2;
    // Lets the writer finish.
    for (int i = 0; i < 1000; i++, usleep(100)) shared.ring.clear();
    pthread_join(w, nullptr);
    printf("%u of %u lost\n", lost, MANY);
    return 0;
}

static void canMessage(uint64_t start, uint32_t id, uint8_t flags, uint8_t len, uint8_t first) {
    CanItem m = {};
    m.id = id;
    m.flags = flags;
    m.len = len;
    for (uint8_t i = 0; i < len; i++) m.data[i] = (uint8_t)(first + i);
    if (!(flags & BB_CAN_ERROR)) {
        const WireBits b = wireBits(m);
        start += (uint64_t)(b.nominal - 1) * TICK_HZ / bitrate + (uint64_t)b.fast * TICK_HZ / CAN_DATA_BITRATE;
    }
    m.t = (uint32_t)start;
    probe.can.receive(m);
}

// Length of many kinds of message, for the test to compare with its own.
static int printBits() {
    for (uint32_t i = 0; i < 3000; i++) {
        CanItem m = {};
        m.id = i * 2654435761u >> 3;
        m.flags = (uint8_t)(i % 32);
        if (!(m.flags & BB_CAN_EXTENDED)) m.id &= 0x7FF;
        if (!(m.flags & BB_CAN_FD)) m.flags &= (uint8_t)~(BB_CAN_RATE_SWITCH | BB_CAN_PASSIVE);
        else m.flags &= (uint8_t)~BB_CAN_REMOTE;
        m.len = canLength((uint8_t)(i / 32 % 16), m.flags & BB_CAN_FD);
        for (uint8_t k = 0; k < m.len; k++) m.data[k] = (uint8_t)(i % 3 ? m.id >> k % 24 : i % 2 * 0xFF);
        printf("%u %u %u ", m.id, m.flags, m.len);
        for (uint8_t k = 0; k < m.len && !(m.flags & BB_CAN_REMOTE); k++) printf("%02x", m.data[k]);
        const WireBits b = wireBits(m);
        printf("- %u %u\n", b.nominal, b.fast);
    }
    return 0;
}

int main(int, char **argv) {
    signal(SIGPIPE, SIG_IGN);
    started = micros64();
    shown = real();
    if (!strcmp(argv[1], "ring")) return checkRing();
    if (!strcmp(argv[1], "bits")) return printBits();
    const bool flood = !strcmp(argv[1], "flood");
    if (flood) most = 60ull * TICK_HZ; // here it has to overflow
    const uint8_t id[8] = {1, 2, 3, 4, 5, 6, 7, 8};
    probe.begin(id);
    WiFiServer server{0};
    WiFiClient client;
    server.begin();

    uint64_t line = ticks64(), byte = line, can = line, stuck = 0;
    probe.analog.due = (uint32_t)line;
    uint32_t sent = 0, messages = 0;
    const char text[] = "Hello from the board\r\n";
    const uint32_t STEP = TICK_HZ / 100000, one = 10 * TICK_HZ / UART_BAUD;
    while (micros64() - started < 60000000) {
        WiFiClient c = server.accept();
        if (c) {
            client.stop();
            client = c;
        }
        const uint64_t t = shown = ticks64();
        for (; line <= t; line += STEP) {
            // D0 runs at 50 Hz, D1 is its inverse, D7 stays high. In a flood D2 never rests.
            const bool on = line / (TICK_HZ / 100) % 2;
            probe.edges.sample((uint16_t)(0x80 | (on ? 1 : 2) | (flood && line / STEP % 2 ? 4 : 0)), (uint32_t)line);
        }
        for (; byte <= t; sent++) {
            // A line every 100 ms, back to back at the configured speed.
            const uint32_t i = sent % (sizeof text - 1);
            probe.uarts[0].receive((uint8_t)text[i], 0, (uint32_t)byte);
            byte += i == sizeof text - 2 ? TICK_HZ / 10 : one;
        }
        // Every 10 ms, and complete well before that.
        for (; can + TICK_HZ / 1000 <= t; can += TICK_HZ / 100, messages++) {
            canMessage(can, 0x123, 0, 8, (uint8_t)messages);
            canMessage(can + TICK_HZ / 1000, 0x18FEEE00, BB_CAN_EXTENDED, 4, 0);
            canMessage(can + TICK_HZ / 500, 0x456, BB_CAN_FD | BB_CAN_RATE_SWITCH, 24, 0);
            canMessage(can + TICK_HZ / 250, 0x7FF, BB_CAN_REMOTE, 2, 0);
            if (messages == 300) canMessage(can + TICK_HZ / 200, BB_CAN_ERR_CRC, BB_CAN_ERROR, 0, 0);
        }
        // Asked at the very moment, as core 2 would, and not as late as this loop is.
        while ((int32_t)((uint32_t)t - probe.analog.due) >= 0 && probe.analog.isDue(probe.analog.due)) {
            // Input k rests at k / 16 of the range; the last one is a sine.
            static Turn turn;
            const double at = (double)probe.analog.due / TICK_HZ;
            for (uint32_t k = 0; k < CH; k++) turn.raw[k] = (uint16_t)(k == CH - 1u ? 2048 + 2000 * sin(at * 2 * M_PI * 5) : k * 256);
            probe.analog.add(turn);
        }
        // In a flood the main loop is held up for half a second now and then.
        if (flood && t > stuck) {
            stuck = t + 2 * TICK_HZ;
            usleep(500000);
        }
        uint8_t buf[64];
        const int got = client.connected() && client.available() ? client.read(buf, sizeof buf) : 0;
        for (int i = 0; i < got; i++) probe.rx.push(buf[i]);
        for (int i = 0; i < 20; i++) probe.run();
        uint32_t n = probe.tx.count();
        if (!client.connected()) probe.tx.clear();
        else if (n && client.availableForWrite() > 0) {
            if (n > sizeof buf) n = sizeof buf;
            for (uint32_t i = 0; i < n; i++) buf[i] = probe.tx[i];
            const int w = (int)client.write(buf, n);
            if (w > 0) probe.tx.drop((uint32_t)w);
        }
        if (real() < shown + most) usleep(20); // no rest while it is behind
    }
}

// Every call from the sketch copies a few bytes into a ring and returns. One place,
// pump(), turns the ring into frames. If the ring fills up, the oldest data goes and
// the hole is reported, so the sketch never waits for the link.
//
// Nothing here runs or takes memory before its first use, and nothing refers to it
// in a release build, so the linker leaves all of it out.
#include "BaudBenchCore.h"
#include "bbench_protocol.h"
#include <math.h>
#include <new>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>

#if defined(ESP32)
#include <esp_system.h>
#include <esp_timer.h>
#include <freertos/FreeRTOS.h>
#include <freertos/task.h>
#endif

// Set these with build flags. The ring holds what the link has not taken yet.
#ifndef BAUDBENCH_BUFFER
#if defined(ESP8266)
#define BAUDBENCH_BUFFER 4096
#else
#define BAUDBENCH_BUFFER 16384
#endif
#endif
#ifndef BAUDBENCH_CHANNELS
#define BAUDBENCH_CHANNELS 24
#endif

namespace baudbench {
namespace {

static_assert(BAUDBENCH_CHANNELS >= 2 && BAUDBENCH_CHANNELS <= 128, "BAUDBENCH_CHANNELS must be 2 to 128");
static_assert(BAUDBENCH_BUFFER >= 1024, "BAUDBENCH_BUFFER must be at least 1024");

#if defined(ESP32)
portMUX_TYPE mux = portMUX_INITIALIZER_UNLOCKED;
struct Lock {
    Lock() { portENTER_CRITICAL(&mux); }
    ~Lock() { portEXIT_CRITICAL(&mux); }
};
uint64_t now() { return (uint64_t)esp_timer_get_time(); }
#else // One thread, and nothing below yields.
struct Lock {
    Lock() {}
    ~Lock() {}
};
uint64_t now() { return micros64(); }
#endif

const uint8_t NONE = 0xFF, LOG = 0;
const size_t NAME = 31, UNIT = 7, TEXT = 200;
const uint32_t HELLO_EVERY = 2000000, SILENCE = 3000000;
// One ADC sample may last 2^32 / 256 µs. Longer holds become several samples.
const uint64_t LONGEST = 16000000;
const uint64_t MOST_HELD = 100;
// The largest frame made from one record, with the gap before it, fits in this.
const size_t ROOM = 360;

struct Channel {
    const char *name;
    float min, step; // step is 0 for a state
    int32_t scale, offset;
    char symbol[UNIT + 2];
    // Written by the sketch, under the lock.
    uint16_t last;
    bool known, clipped;
    uint8_t depth;
    uint32_t lost;
    // Used by pump() only.
    bool sent, holding, warned, cut; // cut: another host got what came before
    uint16_t held;
    uint64_t end; // of what has been sent
};

struct Record {
    uint64_t t;
    uint8_t channel, len;
    uint8_t data[TEXT];
};
const size_t HEAD = 8; // 6 bytes of time, channel, length

struct Core {
    Link *link = nullptr;
    const char *name = "";
    uint32_t boot = 0;
    uint8_t uid[8] = {};

    Channel ch[BAUDBENCH_CHANNELS] = {};
    uint8_t count = 0;
    bool full = false, toldFull = false;
    size_t hello = 128; // Length of HELLO, with room for the device's own names

    uint8_t ring[BAUDBENCH_BUFFER];
    size_t head = 0, used = 0;

    uint8_t announced = 0;
    uint64_t helloAt = 0, heard = 0;
    bool live = false, asked = false;
    uint64_t token = 0, askedAt = 0;
    uint16_t seq = 0;
    uint8_t rx[64];
    size_t rxLen = 0;
    uint8_t tx[1460];
    size_t txLen = 0, txAt = 0;
    uint8_t body[BB_MAX_PAYLOAD];
    size_t n = 0;

    Core() {
        ch[LOG].name = "log";
        count = 1;
        hello += 12;
    }

    // --- ring, under the lock ---
    void put(const uint8_t *p, size_t len) {
        size_t at = (head + used) % sizeof ring;
        size_t first = len < sizeof ring - at ? len : sizeof ring - at;
        memcpy(ring + at, p, first);
        memcpy(ring, p + first, len - first);
        used += len;
    }
    void copy(size_t from, uint8_t *p, size_t len) const {
        size_t at = (head + from) % sizeof ring;
        size_t first = len < sizeof ring - at ? len : sizeof ring - at;
        memcpy(p, ring + at, first);
        memcpy(p + first, ring, len - first);
    }
    void drop(size_t len) {
        head = (head + len) % sizeof ring;
        used -= len;
    }
    void push(uint8_t c, const void *data, uint8_t len) {
        uint8_t h[HEAD];
        while (sizeof ring - used < HEAD + len) {
            copy(0, h, HEAD);
            drop(HEAD + h[7]);
            ch[h[6]].lost += h[6] == LOG ? h[7] : 1;
        }
        // Read under the lock, so the ring is in order of time.
        uint64_t t = now();
        for (int i = 0; i < 6; i++) h[i] = (uint8_t)(t >> (8 * i));
        h[6] = c;
        h[7] = len;
        put(h, HEAD);
        put((const uint8_t *)data, len);
    }
    bool peek(Record &r) const {
        if (!used) return false;
        uint8_t h[HEAD];
        copy(0, h, HEAD);
        r.t = 0;
        for (int i = 0; i < 6; i++) r.t |= (uint64_t)h[i] << (8 * i);
        r.channel = h[6];
        r.len = h[7];
        copy(HEAD, r.data, r.len);
        return true;
    }

    // --- frames ---
    size_t room() const { return sizeof tx - txLen; }
    void u8(uint8_t v) { if (n < sizeof body) body[n++] = v; }
    void le(uint64_t v, int bytes) { for (int i = 0; i < bytes; i++) u8((uint8_t)(v >> (8 * i))); }
    void bytes(const void *p, size_t len) { for (size_t i = 0; i < len; i++) u8(((const uint8_t *)p)[i]); }
    void str(const char *s, size_t most) {
        size_t len = strnlen(s, most);
        u8((uint8_t)len);
        bytes(s, len);
    }
    void frame(uint8_t type, uint8_t channel, uint8_t flags, uint64_t ticks) {
        bb_frame_header_v1_t h = {};
        h.type = type;
        h.channel = channel;
        h.flags = flags;
        h.seq = seq++;
        h.ticks = ticks;
        // The leading zero ends whatever the sketch itself printed to this port.
        if (link->isCable()) tx[txLen++] = 0;
        txLen += bb_encode_frame(h, body, (uint16_t)n, tx + txLen);
        n = 0;
    }
    static size_t wire(size_t payload) { return payload + 18 + (payload + 18) / 254 + 3; }

    void sayHello(uint64_t t) {
        uint8_t streams;
        {
            Lock l;
            streams = count;
        }
        n = 0;
        u8(0); u8(0); u8(streams); u8(0);
        le(1000000, 4); // ticks are microseconds
        le(boot, 4);
        bytes(uid, 8);
        str(name, NAME);
        str("BaudBench Arduino library 0.1.0", 40);
        for (uint8_t i = 0; i < streams; i++) {
            const Channel &c = ch[i];
            size_t at = n;
            le(0, 2);
            u8(i);
            if (i == LOG) {
                u8(BB_STREAM_UART);
                str(c.name, NAME);
                le(10000000, 4); // draws a character as wide as one microsecond
            } else if (c.step == 0) {
                u8(BB_STREAM_GPIO);
                str(c.name, NAME);
                u8(1);
                str(c.name, NAME);
            } else {
                u8(BB_STREAM_ADC);
                str(c.name, NAME);
                u8(strcmp(c.symbol, "V") == 0 ? 0 : strcmp(c.symbol, "A") == 0 ? 1 : 255);
                u8(16);
                le((uint32_t)c.scale, 4);
                le((uint32_t)c.offset, 4);
                str(c.symbol, sizeof c.symbol);
            }
            size_t len = n - at - 2;
            body[at] = (uint8_t)len;
            body[at + 1] = (uint8_t)(len >> 8);
        }
        frame(BB_TYPE_HELLO, 0, 0, t);
        announced = streams;
        helloAt = t + HELLO_EVERY;
    }

    void note(uint8_t level, const char *a, const char *b) {
        n = 0;
        u8(level);
        bytes(a, strnlen(a, NAME));
        bytes(b, strlen(b));
        frame(BB_TYPE_LOG, 0, 0, now());
    }

    // Send the held reading of a value up to t.
    void hold(uint8_t i, uint64_t t) {
        Channel &c = ch[i];
        if (!c.holding || t <= c.end) return;
        uint64_t dt = t - c.end, parts = dt / LONGEST + 1;
        if (parts <= MOST_HELD) {
            n = 0;
            le(dt * 256 / parts, 4);
            for (uint64_t k = 0; k < parts; k++) le(c.held, 2);
            frame(BB_TYPE_ADC, i, 0, c.end);
        }
        c.end = t;
    }
    // Nothing is known between what was sent last and t.
    void gap(uint8_t i, uint32_t lost, uint64_t t) {
        Channel &c = ch[i];
        n = 0;
        u8(c.cut ? BB_GAP_LINK_LOSS : BB_GAP_RING_OVERFLOW); u8(0); u8(0); u8(0);
        le(c.cut ? 0 : lost, 4);
        le(c.sent && c.end < t ? c.end : t, 8);
        frame(BB_TYPE_GAP, i, 0, t);
        c.holding = c.cut = false;
        c.end = t;
    }
    void level(uint8_t i, bool on, uint64_t t) {
        n = 0;
        u8(1); u8(0);
        le(0, 2);
        le(on, 4);
        frame(BB_TYPE_EDGES, i, 0, t);
        ch[i].sent = true;
        ch[i].end = t;
    }
    void reading(uint8_t i, bool known, uint16_t raw, uint64_t t) {
        hold(i, t);
        Channel &c = ch[i];
        c.holding = known;
        c.held = raw;
        c.sent = true;
        c.end = t;
    }

    // Move one record into tx. False when the ring is empty or has to wait.
    bool forward() {
        Record r;
        uint32_t lost;
        {
            Lock l;
            if (!peek(r)) return false;
            if (r.channel >= announced) {
                helloAt = 0;
                return false;
            }
            drop(HEAD + r.len);
            lost = ch[r.channel].lost;
            ch[r.channel].lost = 0;
        }
        Channel &c = ch[r.channel];
        if (lost || c.cut) gap(r.channel, lost, r.t);
        if (r.channel == LOG) {
            n = 0;
            uint32_t span = r.len < 100 ? r.len : 100;
            le(span, 4);
            bytes(r.data, r.len);
            frame(BB_TYPE_UART, LOG, 0, r.t);
            c.sent = true;
            c.end = r.t + span;
        } else if (c.step != 0) {
            reading(r.channel, r.len == 2, (uint16_t)(r.data[0] | r.data[1] << 8), r.t);
        } else {
            // Changes of one state often come in a row. Together they take 3 bytes each.
            n = 0;
            u8(1); u8(0);
            le(0, 2);
            le(r.data[0], 4);
            uint64_t start = r.t, before = r.t;
            uint16_t more = 0;
            const uint8_t channel = r.channel;
            while (more < 40) {
                Lock l;
                if (!peek(r) || r.channel != channel || c.lost || r.t - before > 0x0FFFFFFF) break;
                drop(HEAD + r.len);
                uint32_t d = (uint32_t)(r.t - before);
                do {
                    u8((uint8_t)((d & 0x7F) | (d > 0x7F ? 0x80 : 0)));
                    d >>= 7;
                } while (d);
                u8(r.data[0]);
                before = r.t;
                more++;
            }
            body[2] = (uint8_t)more;
            frame(BB_TYPE_EDGES, channel, 0, start);
            c.sent = true;
            c.end = before;
        }
        return true;
    }

    // With the ring empty: say again what still holds, so a quiet lane is not a dead one.
    void refresh() {
        const uint64_t every = link->isCable() ? 200000 : 50000;
        for (uint8_t i = 0; i < announced && room() >= ROOM; i++) {
            Channel &c = ch[i];
            uint64_t t;
            uint32_t lost;
            uint16_t last;
            bool known, clipped;
            {
                Lock l;
                if (used) return;
                t = now();
                lost = c.lost;
                if (!lost && !c.cut && t < c.end + every) continue;
                c.lost = 0;
                last = c.last;
                known = c.known;
                clipped = c.clipped;
            }
            if (lost || c.cut) gap(i, lost, t);
            if (i == LOG) continue;
            if (c.step == 0) {
                if (known) level(i, last, t);
            } else {
                reading(i, known, last, t);
                if (clipped && !c.warned) {
                    c.warned = true;
                    note(2, c.name, " left its range and is shown clipped");
                }
            }
        }
        if (full && !toldFull && room() >= ROOM) {
            toldFull = true;
            note(2, "", "too many names: some values or states are not shown");
        }
    }

    // --- from the host ---
    void command(uint64_t t) {
        // Undo COBS in place, then check and read the frame.
        size_t in = 0, out = 0;
        while (in < rxLen) {
            uint8_t code = rx[in++];
            if (in + code - 1 > rxLen) return;
            for (uint8_t k = 1; k < code; k++) rx[out++] = rx[in++];
            if (code < 0xFF && in < rxLen) rx[out++] = 0;
        }
        if (out < 18 || rx[0] != BB_MAGIC_V1) return;
        if (bb_crc16(0xFFFF, rx, out - 2) != (uint16_t)(rx[out - 2] | rx[out - 1] << 8)) return;
        if (link->isCable() && !live) start();
        heard = t;
        if (rx[1] == BB_TYPE_HELLO_REQ) helloAt = 0;
        if (rx[1] == BB_TYPE_SYNC_REQ && out == 16 + 8 + 2) {
            token = 0;
            for (int i = 0; i < 8; i++) token |= (uint64_t)rx[16 + i] << (8 * i);
            askedAt = t;
            asked = true;
        }
    }
    void listen() {
        uint8_t in[64];
        for (int turn = 0; turn < 4; turn++) {
            int got = link->read(in, sizeof in);
            uint64_t t = now();
            if (got <= 0) return;
            for (int i = 0; i < got; i++) {
                if (in[i]) {
                    // Too long for any command meant for us: count on, but do not keep it.
                    if (rxLen < sizeof rx) rx[rxLen] = in[i];
                    rxLen++;
                } else {
                    if (rxLen && rxLen <= sizeof rx) command(t);
                    rxLen = 0;
                }
            }
        }
    }

    // A new host. What the last one did not get is a hole of unknown size.
    void start() {
        live = true;
        asked = false;
        helloAt = 0;
        txLen = txAt = 0;
        rxLen = 0;
        for (uint8_t i = 0; i < announced; i++) {
            ch[i].holding = ch[i].warned = false;
            ch[i].cut = ch[i].sent;
        }
        toldFull = false;
    }

    // Returns whether there was anything to do.
    bool pump() {
        if (link->accepted()) start();
        if (!link->connected()) {
            live = false;
            return false;
        }
        listen();
        if (link->isCable() && live && now() - heard > SILENCE) live = false;
        if (!live) return false;
        if (txAt == txLen) {
            txAt = txLen = 0;
            // First, and read the clock last: waiting here would look like a slow link.
            if (asked) {
                asked = false;
                n = 0;
                le(token, 8);
                le(askedAt, 8);
                frame(BB_TYPE_SYNC, 0, BB_SYNC_REPLY, now());
            }
            uint64_t t = now();
            size_t len;
            {
                Lock l;
                len = hello;
            }
            if (t >= helloAt && room() >= wire(len)) sayHello(t);
            while (room() >= ROOM)
                if (!forward()) break;
            if (room() >= ROOM) refresh();
        }
        if (txAt == txLen) return false;
        size_t done = link->write(tx + txAt, txLen - txAt);
        txAt += done;
        return done > 0;
    }
};

// Made on first use, so that names and values from before BB_BEGIN are kept.
Core *core() {
    static Core *c = new (std::nothrow) Core();
    return c;
}

uint8_t channel(const char *name, const Channel &like, size_t size) {
    Core *k = core();
    if (!k) return NONE;
    Lock l;
    for (uint8_t i = 1; i < k->count; i++)
        if ((k->ch[i].step == 0) == (like.step == 0) && strncmp(k->ch[i].name, name, NAME) == 0) return i;
    if (k->count >= BAUDBENCH_CHANNELS || k->hello + size > BB_MAX_PAYLOAD) {
        k->full = true;
        return NONE;
    }
    k->ch[k->count] = like;
    k->ch[k->count].name = name;
    k->hello += size;
    return k->count++;
}

class SerialLink : public Link {
public:
    explicit SerialLink(Stream &s) : port(s) {}
    bool accepted() override { return false; }
    bool connected() override { return true; }
    bool isCable() const override { return true; }
    int read(uint8_t *to, size_t n) override {
        size_t i = 0;
        while (i < n && port.available() > 0) to[i++] = (uint8_t)port.read();
        return (int)i;
    }
    size_t write(const uint8_t *from, size_t n) override {
        int room = port.availableForWrite();
        if (room <= 0) return 0;
        return port.write(from, (size_t)room < n ? (size_t)room : n);
    }

private:
    Stream &port;
};

void identify(Core &k) {
#if defined(ESP32)
    k.boot = esp_random();
    uint64_t id = ESP.getEfuseMac();
    const char *why = "unknown";
    switch (esp_reset_reason()) {
    case ESP_RST_POWERON: why = "power on"; break;
    case ESP_RST_EXT: why = "reset pin"; break;
    case ESP_RST_SW: why = "software restart"; break;
    case ESP_RST_PANIC: why = "crash"; break;
    case ESP_RST_INT_WDT:
    case ESP_RST_TASK_WDT:
    case ESP_RST_WDT: why = "watchdog"; break;
    case ESP_RST_DEEPSLEEP: why = "woke from deep sleep"; break;
    case ESP_RST_BROWNOUT: why = "brownout"; break;
    default: break;
    }
    log("reset reason: %s", why);
#else
    k.boot = ESP.random();
    uint64_t id = ESP.getChipId();
    log("reset reason: %s", ESP.getResetReason().c_str());
#endif
    memcpy(k.uid, &id, sizeof k.uid);
}

#if defined(ESP32)
void task(void *) {
    for (;;)
        if (!core()->pump()) vTaskDelay(pdMS_TO_TICKS(2) ? pdMS_TO_TICKS(2) : 1);
}
#endif

} // namespace

void begin(const char *name, Link *link) {
    Core *k = core();
    if (!k || !link || k->link) return;
    k->name = name;
    identify(*k);
    k->link = link;
#if defined(ESP32)
    xTaskCreate(task, "baudbench", 4096, nullptr, 1, nullptr);
#endif
}

void beginSerial(const char *name, Stream &port) { begin(name, new SerialLink(port)); }

void loop() {
#if !defined(ESP32)
    Core *k = core();
    if (k && k->link) k->pump();
#endif
}

uint8_t valueChannel(const char *name, float min, float max, const char *unit) {
    Channel c = {};
    if (!(max > min)) max = min + 1;
    // The format holds steps up to 2.1 and offsets up to 2147, so large ranges are
    // shown in thousands or more: 12.5 krpm.
    static const char prefix[] = {0, 'k', 'M', 'G', 'T'};
    double divide = 1;
    size_t p = 0;
    while (p + 1 < sizeof prefix && ((max - min) / divide > 140000 || fabs(min / divide) > 2147)) {
        divide *= 1000;
        p++;
    }
    if (prefix[p]) c.symbol[0] = prefix[p];
    strncat(c.symbol, unit, UNIT);
    double nano = ceil(((double)max - min) / divide / 65535 * 1e9);
    if (nano < 1) nano = 1;
    c.scale = (int32_t)nano;
    c.offset = (int32_t)lround(min / divide * 1e6);
    c.min = min;
    c.step = (float)(nano * 1e-9 * divide);
    return channel(name, c, 2 + 2 + 1 + strnlen(name, NAME) + 10 + 1 + strlen(c.symbol));
}

uint8_t stateChannel(const char *name) {
    Channel c = {};
    return channel(name, c, 2 + 2 + 2 * (1 + strnlen(name, NAME)) + 1);
}

void value(uint8_t i, float v) {
    if (i == NONE) return;
    Core *k = core();
    Channel &c = k->ch[i];
    const bool known = !isnan(v);
    float raw = known ? (v - c.min) / c.step + 0.5f : 0;
    const bool clipped = raw < -0.5f || raw > 65536.5f;
    const uint16_t r = raw <= 0 ? 0 : raw >= 65535 ? 65535 : (uint16_t)raw;
    const uint8_t data[2] = {(uint8_t)r, (uint8_t)(r >> 8)};
    Lock l;
    if (clipped) c.clipped = true;
    // A value holds until it changes, so repeating it costs nothing.
    if (c.known == known && c.last == r) return;
    c.known = known;
    c.last = r;
    k->push(i, data, known ? 2 : 0);
}

// Under the lock
static void set(Core *k, uint8_t i, bool on) {
    Channel &c = k->ch[i];
    if (c.known && c.last == on) return;
    c.known = true;
    c.last = on;
    const uint8_t data = on;
    k->push(i, &data, 1);
}

void state(uint8_t i, bool on) {
    if (i == NONE) return;
    Core *k = core();
    Lock l;
    set(k, i, on);
}

void enter(uint8_t i) {
    if (i == NONE) return;
    Core *k = core();
    Lock l;
    // Nested or in several tasks at once: high until the last one leaves.
    k->ch[i].depth++;
    set(k, i, true);
}

void leave(uint8_t i) {
    if (i == NONE) return;
    Core *k = core();
    Lock l;
    if (--k->ch[i].depth == 0) set(k, i, false);
}

void log(const char *format, ...) {
    Core *k = core();
    if (!k) return;
    char text[TEXT + 1];
    va_list a;
    va_start(a, format);
    int n = vsnprintf(text, TEXT, format, a);
    va_end(a);
    if (n < 0) return;
    if (n > (int)TEXT - 1) {
        n = TEXT - 1;
        memcpy(text + n - 3, "...", 3);
    }
    text[n++] = '\n';
    Lock l;
    k->push(LOG, text, (uint8_t)n);
}

} // namespace baudbench

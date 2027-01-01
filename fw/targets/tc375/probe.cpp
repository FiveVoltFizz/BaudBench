#include "probe.h"
#include <string.h>

namespace {
const uint32_t HELLO_EVERY = 2 * TICK_HZ, LEVEL_EVERY = TICK_HZ / 20, SILENCE = 3 * TICK_HZ;
// Small pieces wait this long for company, because a frame for each would fill the link.
const uint32_t PATIENCE = TICK_HZ / 100;
const uint32_t TEXT = 128, TURNS = 64, ENOUGH_EDGES = 64, ENOUGH_MESSAGES = 16;
// Payload after which a frame of many items is closed.
const uint16_t PLENTY = 500;
// Stop preparing frames at this many bytes: an answer about the time has to get past them.
const uint32_t AHEAD = 1024;
// How far behind the pins another core may be.
const uint32_t LAG = TICK_HZ / 10000;
} // namespace

uint64_t Probe::now() {
    const uint32_t t = ticks();
    if (t < last) wraps++;
    last = t;
    return (uint64_t)wraps << 32 | t;
}
// A time from the rings, at most 21 seconds from now.
uint64_t Probe::expand(uint32_t t) {
    const uint64_t at = now();
    return at + (int64_t)(int32_t)(t - (uint32_t)at);
}

void Probe::begin(const uint8_t id[8]) {
    memcpy(uid, id, sizeof uid);
    for (uint8_t i = 0; i < PORTS; i++) baud[i] = UART_BAUD;
    bitrate = CAN_BITRATE;
    wraps = 1; // so that no time is ever before zero
    capturing = true;
}

// --- frames ---

void Probe::u8(uint8_t v) {
    if (n < sizeof body) body[n] = v;
    n++;
}
void Probe::le(uint64_t v, uint8_t bytes) {
    for (; bytes; bytes--, v >>= 8) u8((uint8_t)v);
}
void Probe::varint(uint32_t v) {
    for (; v > 0x7F; v >>= 7) u8((uint8_t)(v | 0x80));
    u8((uint8_t)v);
}
void Probe::str(const char *s) {
    const uint8_t len = (uint8_t)strnlen(s, 40);
    u8(len);
    for (uint8_t i = 0; i < len; i++) u8((uint8_t)s[i]);
}
// Sends what is in `body`. The caller made sure that there is room.
void Probe::frame(uint8_t type, uint8_t channel, uint8_t flags, uint64_t t) {
    const uint16_t size = n;
    n = 0;
    if (size > sizeof body) return;
    bb_frame_header_v1_t h = {};
    h.type = type;
    h.channel = channel;
    h.flags = flags;
    h.seq = seq++;
    h.ticks = t;
    const size_t len = bb_encode_frame(h, body, size, wire);
    for (size_t i = 0; i < len; i++) tx.push(wire[i]);
}
void Probe::done(uint8_t channel, uint64_t t) {
    end[channel] = t;
    sent[channel] = true;
    cut[channel] = false;
}
// Says that something is missing before t, if it is. Nothing else may be in `body` yet.
void Probe::gap(uint8_t channel, uint32_t lost, uint64_t t) {
    if (!lost && !cut[channel]) return;
    const uint64_t from = sent[channel] && end[channel] < t ? end[channel] : t;
    le(cut[channel] ? BB_GAP_LINK_LOSS : BB_GAP_RING_OVERFLOW, 4);
    le(cut[channel] ? 0 : lost, 4);
    le(from, 8);
    frame(BB_TYPE_GAP, channel, 0, t);
}

void Probe::hello(uint64_t t) {
    le(0, 2);
    u8(STREAMS);
    u8(0);
    le(TICK_HZ, 4);
    le(boot, 4);
    for (uint8_t i = 0; i < 8; i++) u8(uid[i]);
    str(PROBE_NAME);
    str("bbench-fw-tc375 0.1.0");
    for (uint8_t i = 0; i < STREAMS; i++) {
        const uint16_t at = n;
        le(0, 2);
        u8(i);
        if (i < PORTS) {
            u8(BB_STREAM_UART);
            str(UART_NAMES[i]);
            le(baud[i], 4);
        } else if (i == LOGIC) {
            u8(BB_STREAM_GPIO);
            str("logic");
            u8(LINE_COUNT);
            for (uint8_t k = 0; k < LINE_COUNT; k++) str(LINES[k]);
        } else if (i == CAN) {
            u8(BB_STREAM_CAN);
            str(CAN_NAME);
            le(bitrate, 4);
            le(CAN_DATA_BITRATE, 4);
        } else {
            const Analog &a = ANALOG[i - FIRST_ANALOG];
            u8(BB_STREAM_ADC);
            str(a.name);
            u8(a.watched ? 0 : 255);
            u8(ANALOG_BITS);
            // Nanovolts per step, before the divider.
            le((uint64_t)SUPPLY_MV * 1000000 * (a.top + a.bottom) / a.bottom >> ANALOG_BITS, 4);
            le(0, 4);
            str("V");
        }
        if (n <= sizeof body) {
            body[at] = (uint8_t)(n - at - 2);
            body[at + 1] = (uint8_t)((n - at - 2) >> 8);
        }
    }
    frame(BB_TYPE_HELLO, 0, 0, t);
    helloAt = t + HELLO_EVERY;
}

// Bytes that followed each other without a pause.
bool Probe::sendUart(uint8_t i) {
    const Ring<Byte, 1024> &r = uarts[i].ring;
    const uint32_t waiting = r.count(), one = (10 * TICK_HZ + baud[i] / 2) / baud[i];
    if (!waiting) return false;
    const Byte first = r[0];
    uint32_t len = 1, to = first.t;
    while (len < waiting && len < TEXT) {
        const Byte &b = r[len];
        if (b.lost || b.flags != first.flags || b.t - to > 2 * one) break;
        to = b.t;
        len++;
    }
    // It may still go on.
    if (len == waiting && len < TEXT && ticks() - to < TICK_HZ / 500 + 3 * one) return false;
    const uint64_t stop = expand(to), start = stop - (to - first.t) - one;
    gap(i, first.lost, start);
    le(stop - start, 4);
    for (uint32_t k = 0; k < len; k++) u8(r[k].data);
    frame(BB_TYPE_UART, i, first.flags, start);
    uarts[i].ring.drop(len);
    done(i, stop);
    return true;
}

bool Probe::sendEdges() {
    const Ring<Edge, 4096> &r = edges.ring;
    const uint32_t waiting = r.count();
    if (!waiting) return false;
    const Edge first = r[0];
    if (waiting < ENOUGH_EDGES && ticks() - first.t < PATIENCE) return false;
    const uint64_t start = expand(first.t);
    gap(LOGIC, first.lost, start);
    const uint8_t wide = LINE_COUNT > 8 ? 2 : 1;
    u8(wide);
    u8(0);
    le(0, 2);
    le(first.state, 4);
    uint32_t len = 1, before = first.t;
    for (; len < waiting && n < PLENTY && !r[len].lost; len++) {
        varint(r[len].t - before);
        le(r[len].state, wide);
        before = r[len].t;
    }
    body[2] = (uint8_t)(len - 1);
    body[3] = (uint8_t)((len - 1) >> 8);
    frame(BB_TYPE_EDGES, LOGIC, 0, start);
    level = r[len - 1].state;
    levelKnown = true;
    edges.ring.drop(len);
    done(LOGIC, start + (before - first.t));
    return true;
}

// Say again what the lines are, so that a quiet bus is not taken for a dead probe.
bool Probe::sendLevel() {
    const uint64_t t = now() - LAG;
    if (!levelKnown || t < end[LOGIC] + LEVEL_EVERY) return false;
    fence();
    if (edges.ring.count()) return false;
    u8(1);
    le(0, 3);
    if (LINE_COUNT > 8) body[0] = 2;
    le(level, 4);
    frame(BB_TYPE_EDGES, LOGIC, 0, t);
    done(LOGIC, t);
    return true;
}

uint64_t Probe::began(const CanItem &m) {
    const uint64_t t = expand(m.t);
    if (m.flags & BB_CAN_ERROR) return t;
    const WireBits bits = wireBits(m);
    // The controller hands a message over one bit before its end.
    uint64_t length = (uint64_t)(bits.nominal - 1) * TICK_HZ / bitrate;
    if (bits.fast) length += (uint64_t)bits.fast * TICK_HZ / CAN_DATA_BITRATE;
    return t - length;
}

bool Probe::sendCan() {
    const Ring<CanItem, 512> &r = can.ring;
    const uint32_t waiting = r.count();
    if (!waiting || (waiting < ENOUGH_MESSAGES && ticks() - r[0].t < PATIENCE)) return false;
    uint64_t start = began(r[0]);
    if (sent[CAN] && start < end[CAN]) start = end[CAN];
    gap(CAN, r[0].lost, start);
    uint64_t before = start;
    uint32_t len = 0;
    for (; len < waiting && n < PLENTY; len++) {
        const CanItem &m = r[len];
        if (len && m.lost) break;
        uint64_t t = began(m);
        if (t < before) t = before;
        varint((uint32_t)(t - before));
        u8(m.flags);
        u8(m.len);
        le(m.id, 4);
        if (!(m.flags & (BB_CAN_REMOTE | BB_CAN_ERROR)))
            for (uint8_t k = 0; k < m.len; k++) u8(m.data[k]);
        before = t;
    }
    frame(BB_TYPE_CAN, CAN, 0, start);
    can.ring.drop(len);
    done(CAN, before);
    return true;
}

// A block of turns goes out as one frame for each input, one frame per call.
bool Probe::sendAnalog() {
    const Ring<Turn, 1024> &r = analog.ring;
    if (!block) {
        const uint32_t waiting = r.count();
        if (!waiting) return false;
        uint32_t len = 1;
        while (len < waiting && len < TURNS && !r[len].lost) len++;
        if (len == waiting && len < TURNS) return false;
        block = len;
        input = 0;
    }
    const uint8_t channel = FIRST_ANALOG + input;
    const uint64_t start = expand(r[0].t);
    gap(channel, r[0].lost, start);
    le((uint64_t)TURN_TICKS * 256, 4);
    for (uint32_t k = 0; k < block; k++) le(r[k].raw[input], 2);
    frame(BB_TYPE_ADC, channel, 0, start);
    done(channel, start + (uint64_t)block * TURN_TICKS);
    if (++input == CH) {
        analog.ring.drop(block);
        block = 0;
    }
    return true;
}

// One frame of whoever has something, taking turns.
bool Probe::sendOne() {
    const uint8_t ALL = PORTS + 4;
    for (uint8_t tries = 0; tries < ALL; tries++) {
        const uint8_t k = turn;
        turn = (uint8_t)((k + 1) % ALL);
        const bool any = k < PORTS        ? sendUart(k)
                         : k == PORTS     ? sendEdges()
                         : k == PORTS + 1 ? sendLevel()
                         : k == PORTS + 2 ? sendCan()
                                          : sendAnalog();
        if (any) return true;
    }
    return false;
}

// --- the app ---

// Nobody was there to take what was captured, or nobody is any more.
void Probe::forget() {
    for (uint8_t i = 0; i < PORTS; i++) uarts[i].ring.clear();
    edges.ring.clear();
    edges.wanted = edges.wanted + 1;
    analog.ring.clear();
    can.ring.clear();
    block = 0;
    levelKnown = false;
    for (uint8_t i = 0; i < STREAMS; i++) cut[i] = sent[i];
}

void Probe::command(uint64_t t) {
    uint8_t *c = command_;
    uint32_t in = 0, out = 0;
    while (in < commandLen) {
        const uint8_t code = c[in++];
        if (in + code - 1 > commandLen) return;
        for (uint8_t k = 1; k < code; k++) c[out++] = c[in++];
        if (code < 0xFF && in < commandLen) c[out++] = 0;
    }
    if (out < 18 || c[0] != BB_MAGIC_V1) return;
    if (bb_crc16(0xFFFF, c, out - 2) != (uint16_t)(c[out - 2] | c[out - 1] << 8)) return;

    heard = t;
    if (!active) {
        active = true;
        asked = false;
        capturing = true;
        helloAt = 0;
        // Nobody can foresee when the first command comes, and it stays until the next reset.
        if (!boot) boot = (uint32_t)(t * 2654435761u) | 1;
        tx.push(0); // ends whatever was on its way before
        forget();
    }
    const uint8_t *b = c + 16, channel = c[2];
    const uint32_t size = out - 18;
    switch (c[1]) {
    case BB_TYPE_HELLO_REQ: helloAt = 0; break;
    case BB_TYPE_SYNC_REQ:
        if (size != 8) break;
        memcpy(token, b, 8);
        askedAt = t;
        asked = true;
        break;
    case BB_TYPE_CAPTURE:
        if (size < 1) break;
        if ((b[0] != 0) != capturing) forget();
        capturing = b[0] != 0;
        break;
    case BB_TYPE_UART_CONFIG: {
        if (size < 4) break;
        const uint32_t v = (uint32_t)b[3] << 24 | (uint32_t)b[2] << 16 | (uint32_t)b[1] << 8 | b[0];
        if (channel < PORTS && v >= 300 && v <= 5000000) {
            setUartBaud(channel, v);
            baud[channel] = v;
        } else if (channel == CAN && v >= 50000 && v <= 1000000) {
            setCanBitrate(v);
            bitrate = v;
        }
        helloAt = 0;
        break;
    }
    }
}

void Probe::listen(uint64_t t) {
    for (uint32_t k = rx.count(); k; k--) {
        const uint8_t b = rx[0];
        rx.drop(1);
        if (b) {
            // Too long for any command meant for us: count on, but do not keep it.
            if (commandLen < sizeof command_) command_[commandLen] = b;
            if (commandLen < 0xFF) commandLen++;
        } else {
            if (commandLen && commandLen <= sizeof command_) command(t);
            commandLen = 0;
        }
    }
}

void Probe::run() {
    const uint64_t t = now();
    listen(t);
    if (active && t > heard + SILENCE) {
        active = false;
        forget();
    }
    if (!active || !capturing) {
        // Nobody takes what the other cores go on capturing.
        if (edges.ring.room() < 2048 || can.ring.room() < 256 || analog.ring.room() < 512) forget();
    }
    if (!active) return;
    // Before anything else, and read the clock last: waiting in here would look like a slow link.
    if (asked) {
        if (tx.count()) return;
        asked = false;
        for (uint8_t i = 0; i < 8; i++) u8(token[i]);
        le(askedAt, 8);
        frame(BB_TYPE_SYNC, 0, BB_SYNC_REPLY, now());
        return;
    }
    // Two frames at most: a gap, and what comes after it.
    if (tx.count() > AHEAD || tx.room() < 2 * BB_MAX_WIRE) return;
    if (t >= helloAt) hello(t);
    else if (capturing) sendOne();
}

// --- CAN ---

uint8_t canLength(uint8_t dlc, bool fd) {
    static const uint8_t LONG[] = {12, 16, 20, 24, 32, 48, 64};
    return dlc <= 8 ? dlc : fd ? LONG[(dlc - 9) % 7] : 8;
}

namespace {
struct Counter {
    uint32_t bits = 0, run = 0, crc = 0;
    bool last = true;
    void raw(bool b) {
        run = b == last && bits ? run + 1 : 1;
        last = b;
        bits++;
        if (run == 5) {
            run = 1;
            last = !b;
            bits++;
        }
    }
    void put(uint32_t v, uint32_t n) {
        while (n--) {
            const bool b = v >> n & 1;
            const bool feed = b != (crc >> 14 & 1);
            crc = (crc << 1 & 0x7FFF) ^ (feed ? 0x4599 : 0);
            raw(b);
        }
    }
};
} // namespace

WireBits wireBits(const CanItem &m) {
    const bool fd = m.flags & BB_CAN_FD, fast = m.flags & BB_CAN_RATE_SWITCH;
    const uint32_t rtr = !fd && (m.flags & BB_CAN_REMOTE) ? 1 : 0;
    Counter w;
    w.put(0, 1);
    if (m.flags & BB_CAN_EXTENDED) {
        w.put(m.id >> 18, 11);
        w.put(3, 2);
        w.put(m.id, 18);
        w.put(rtr, 1);
    } else {
        w.put(m.id, 11);
        w.put(rtr, 1);
        w.put(0, 1);
    }
    uint32_t head = 0;
    if (fd) {
        w.put(2, 2);
        w.put(fast, 1);
        head = w.bits;
        w.put(m.flags & BB_CAN_PASSIVE ? 1 : 0, 1);
    } else {
        w.put(0, m.flags & BB_CAN_EXTENDED ? 2 : 1);
    }
    uint8_t dlc = 0;
    while (dlc < 15 && canLength(dlc, true) < m.len) dlc++;
    w.put(dlc, 4);
    if (!(m.flags & BB_CAN_REMOTE))
        for (uint8_t i = 0; i < m.len; i++) w.put(m.data[i], 8);
    // CRC delimiter, ACK, ACK delimiter and seven bits of EOF.
    const uint32_t TAIL = 10;
    if (!fd) {
        const uint32_t crc = w.crc;
        for (uint32_t i = 15; i--;) w.raw(crc >> i & 1);
        return {w.bits + TAIL, 0};
    }
    // Stuff count and CRC, with a stuff bit before every four.
    const uint32_t rest = w.bits - head + (m.len > 16 ? 25 + 7 : 21 + 6);
    return fast ? WireBits{head + TAIL, rest} : WireBits{head + TAIL + rest, 0};
}

#include "probe.h"
#include "bbench_protocol.h"
#include <string.h>

namespace {
const uint32_t HELLO_EVERY = 2 * TICK_HZ, NETWORK_EVERY = TICK_HZ, LEVEL_EVERY = TICK_HZ / 20;
const uint32_t SILENCE = 3 * TICK_HZ;
// The largest data frame, with the gap before it, fits in this.
const uint16_t ROOM = 256;
const uint16_t EDGE_BYTES = 180;
// What shifting does, without the 64 single steps the compiler makes of it.
inline uint64_t join(uint32_t high, uint32_t low) {
    union {
        uint32_t half[2];
        uint64_t whole;
    } u;
    u.half[0] = low;
    u.half[1] = high;
    return u.whole;
}
// Changes wait this long for company, because a frame for each would fill the link.
const uint8_t ENOUGH_EDGES = 28;
const uint32_t EDGE_WAIT = TICK_HZ / 50;
} // namespace

uint64_t Probe::now() {
    const uint32_t t = ticks();
    if (t < last) wraps++;
    last = t;
    return join(wraps, t);
}
// A time from the rings, at most 18 minutes from now.
uint64_t Probe::expand(uint32_t t) {
    const uint64_t n = now();
    return n + (int64_t)(int32_t)(t - (uint32_t)n);
}

void Probe::begin(uint32_t bootId, const uint8_t id[8], Link *c, Link *w) {
    boot = bootId;
    memcpy(uid, id, sizeof uid);
    cable = c;
    network = w;
    for (uint8_t i = 0; i < PORTS; i++) baud[i] = UART_BAUD;
    memset(end, 0, sizeof end);
    memset(sent, 0, sizeof sent);
    memset(cut, 0, sizeof cut);
    memset(next, 0, sizeof next);
}

void Probe::setNetwork(uint8_t state, const uint8_t address[4]) {
    net = state;
    memcpy(ip, address, sizeof ip);
    netAt = 0;
}

// --- frames ---

void Probe::u8(uint8_t v) {
    if (n < sizeof tx) tx[n] = v;
    n++;
}
// Room for a lot at once. A data frame always finds it, see ROOM.
uint8_t *Probe::claim(uint16_t bytes) {
    uint8_t *to = tx + n;
    n += bytes;
    return to;
}
void Probe::le(uint32_t v, uint8_t bytes) {
    while (bytes--) {
        u8((uint8_t)v);
        v >>= 8;
    }
}
void Probe::le64(uint64_t v) {
    le((uint32_t)v, 4);
    le((uint32_t)(v >> 32), 4);
}
void Probe::str(const char *s) {
    const uint8_t len = (uint8_t)strnlen(s, 40);
    u8(len);
    for (uint8_t i = 0; i < len; i++) u8((uint8_t)s[i]);
}
void Probe::open(uint8_t type, uint8_t channel, uint8_t flags, uint64_t t) {
    frame = txLen;
    n = frame + 1; // one byte of room for COBS
    u8(BB_MAGIC_V1);
    u8(type);
    u8(channel);
    u8(flags);
    le(0, 4); // sequence and length
    le64(t);
}
// Adds the checksum and turns the frame into COBS where it stands. That works as long as
// there is a zero at least every 254 bytes, which the header and every record of a HELLO have.
void Probe::close() {
    if ((size_t)n + 3 > sizeof tx) return; // does not fit: names are far too long
    const uint16_t len = n - frame - 17;
    uint8_t *h = tx + frame + 1;
    h[4] = (uint8_t)seq;
    h[5] = (uint8_t)(seq >> 8);
    h[6] = (uint8_t)len;
    h[7] = (uint8_t)(len >> 8);
    uint16_t crc = 0xFFFF;
    const uint8_t *stop = tx + n;
    for (const uint8_t *p = h; p != stop; p++) crc = crcByte(crc, *p);
    le(crc, 2);
    stop = tx + n;
    uint8_t *zero = tx + frame;
    for (uint8_t *p = h; p != stop; p++) {
        if (*p) continue;
        if (p - zero > 254) return;
        *zero = (uint8_t)(p - zero);
        zero = p;
    }
    if (stop - zero > 254) return;
    *zero = (uint8_t)(stop - zero);
    u8(0);
    seq++;
    txLen = n;
}

void Probe::sayHello(uint64_t t) {
    open(BB_TYPE_HELLO, 0, 0, t);
    u8(0);
    u8(0);
    u8(FIRST_ANALOG + CH);
    u8(0);
    le(TICK_HZ, 4);
    le(boot, 4);
    for (uint8_t i = 0; i < 8; i++) u8(uid[i]);
    str(PROBE_NAME);
    str("bbench-fw-mega 0.1.0");
    for (uint8_t i = 0; i < FIRST_ANALOG + CH; i++) {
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
        } else {
            const Analog &a = ANALOG[i - FIRST_ANALOG];
            u8(BB_STREAM_ADC);
            str(a.name);
            u8(a.watched ? 0 : 255);
            u8(ANALOG_BITS);
            // Nanovolts per step, before the divider.
            le((uint32_t)((uint64_t)SUPPLY_MV * 1000000 * (a.top + a.bottom) / a.bottom >> ANALOG_BITS), 4);
            le(0, 4);
            str("V");
        }
        if (n <= sizeof tx) tx[at] = (uint8_t)(n - at - 2);
    }
    close();
    helloAt = t + HELLO_EVERY;
    turn = 0; // consoles have the least room to wait in
}

void Probe::sayNetwork(uint64_t t) {
    open(BB_TYPE_NET_STATUS, 0, 0, t);
    u8(net);
    u8(0);
    le(PORT, 2);
    for (uint8_t i = 0; i < 4; i++) u8(ip[i]);
    close();
    netAt = t + NETWORK_EVERY;
}

// Nothing is known between from and t.
void Probe::gap(uint8_t channel, bool cutOff, uint32_t lost, uint64_t from, uint64_t t) {
    open(BB_TYPE_GAP, channel, 0, t);
    le(cutOff ? BB_GAP_LINK_LOSS : BB_GAP_RING_OVERFLOW, 4);
    le(cutOff ? 0 : lost, 4);
    le64(from < t ? from : t);
    close();
}

bool Probe::sendUart(uint8_t i) {
    Chunk c;
    if (!uarts[i].peek(c)) return false;
    const uint64_t to = expand(c.end), from = to - (c.end - c.start);
    if (c.lost || cut[i]) gap(i, cut[i], c.lost, sent[i] ? end[i] : from, from);
    open(BB_TYPE_UART, i, c.flags, from);
    le(c.end - c.start, 4);
    const uint16_t whole = 256 - c.from;
    const uint8_t straight = c.len < whole ? c.len : (uint8_t)whole;
    uint8_t *text = claim(c.len);
    memcpy(text, uarts[i].buf + c.from, straight);
    memcpy(text + straight, uarts[i].buf, c.len - straight);
    close();
    uarts[i].release(c);
    end[i] = to;
    sent[i] = true;
    cut[i] = false;
    return true;
}

bool Probe::sendEdges() {
    uint8_t tail = edges.tail;
    const uint8_t head = edges.head;
    if (tail == head) return false;
    const Edge first = edges.q[tail];
    if (((head - tail) & (EdgeRing::SIZE - 1)) < ENOUGH_EDGES && ticks() - first.t < EDGE_WAIT) return false;
    const bool holed = edges.marked && edges.mark == tail;
    const uint16_t lost = holed ? edges.hole : 0;
    const uint64_t start = expand(first.t);
    if (lost || cut[LOGIC]) gap(LOGIC, cut[LOGIC], lost, sent[LOGIC] ? end[LOGIC] : start, start);
    open(BB_TYPE_EDGES, LOGIC, 0, start);
    u8(1);
    u8(0);
    const uint16_t count = n;
    le(0, 2);
    le(first.state, 4);
    uint8_t more = 0;
    uint32_t before = first.t;
    for (;;) {
        tail = (tail + 1) & (EdgeRing::SIZE - 1);
        if (tail == head || n - frame > EDGE_BYTES) break;
        if (!holed && edges.marked && edges.mark == tail) break;
        const Edge &e = edges.q[tail];
        uint32_t d = e.t - before;
        while (d > 0x7F) {
            u8((uint8_t)d | 0x80);
            d >>= 7;
        }
        u8((uint8_t)d);
        u8(e.state);
        before = e.t;
        more++;
    }
    edges.tail = tail;
    if (holed) edges.marked = false;
    tx[count] = more;
    close();
    end[LOGIC] = start + (before - first.t);
    sent[LOGIC] = true;
    cut[LOGIC] = false;
    return true;
}

// Say again what the lines are, so that a quiet bus is not taken for a dead probe.
bool Probe::sendLevel() {
    if (now() < end[LOGIC] + LEVEL_EVERY) return false;
    uint32_t t;
    uint8_t state;
    {
        Lock l;
        if (edges.head != edges.tail || edges.due) return false;
        t = ticks();
        state = edges.sent;
    }
    const uint64_t at = expand(t);
    open(BB_TYPE_EDGES, LOGIC, 0, at);
    u8(1);
    le(0, 3);
    le(state, 4);
    close();
    end[LOGIC] = at;
    return true;
}

// Every input sends its readings at another moment, so that room gets free little by little.
bool Probe::sendInput(uint8_t i, const AnalogRing::View &v) {
    const uint16_t from = next[i];
    const bool before = v.beforeHole(from), holed = v.marked && from == v.mark;
    // What a hole follows will not grow any more, so it goes out as it is.
    const bool flush = before || v.lost;
    uint16_t count = (uint16_t)((before ? v.mark : v.done) - from);
    uint8_t want = (uint8_t)(i * EACH / CH - from) % EACH;
    if (!want) want = EACH;
    if (count > want) count = want;
    else if (!count || (count < want && !flush)) return false;

    const uint8_t channel = FIRST_ANALOG + i;
    const uint16_t bit = 1u << i;
    const uint64_t t = expand(v.time(from) + (uint32_t)i * CONVERSION_TICKS);
    if (cutInputs & bit) gap(channel, true, 0, analogEnd + (int64_t)((int32_t)reached[i] * (int32_t)TURN_TICKS), t);
    else if (holed) gap(channel, false, v.hole, t - (uint32_t)v.hole * TURN_TICKS, t);
    open(BB_TYPE_ADC, channel, 0, t);
    le((uint32_t)TURN_TICKS * 256, 4);
    uint8_t *to = claim(2 * count);
    uint8_t row = from % AnalogRing::TURNS;
    const uint16_t *at = &analog.raw[row][i];
    for (uint8_t k = (uint8_t)count; k; k--) {
        *to++ = (uint8_t)*at;
        *to++ = (uint8_t)(*at >> 8);
        at += CH;
        if (++row == AnalogRing::TURNS) {
            row = 0;
            at = &analog.raw[0][i];
        }
    }
    close();
    sentInputs |= bit;
    cutInputs &= ~bit;
    next[i] = from + count;
    return true;
}
bool Probe::sendAnalog() {
    const AnalogRing::View v = analog.view();
    for (uint8_t tries = 0; tries < CH; tries++) {
        const uint8_t i = input;
        input = i + 1 == CH ? 0 : i + 1;
        if (!sendInput(i, v)) continue;
        uint16_t most = 0;
        for (uint8_t k = 0; k < CH; k++) {
            const uint16_t left = v.done - next[k];
            if (left > most) most = left;
        }
        analog.release(v.done - most);
        return true;
    }
    return false;
}

// One frame of whoever has something, taking turns.
bool Probe::sendOne() {
    const uint8_t LEVEL = PORTS + 1, READINGS = PORTS + 2;
    for (uint8_t tries = 0; tries <= READINGS; tries++) {
        const uint8_t k = turn;
        turn = k == READINGS ? 0 : k + 1;
        if (k < PORTS ? sendUart(k) : k == LOGIC ? sendEdges() : k == LEVEL ? sendLevel() : sendAnalog()) return true;
    }
    return false;
}

void Probe::fill() {
    txAt = txLen = 0;
    // First, and read the clock last: waiting in here would look like a slow link.
    if (asked) {
        if (!active->idle()) return;
        asked = false;
        turn = 0;
        open(BB_TYPE_SYNC, 0, BB_SYNC_REPLY, now());
        for (uint8_t i = 0; i < 8; i++) u8(token[i]);
        le64(askedAt);
        close();
        return;
    }
    const uint64_t t = now();
    if (t >= helloAt) return sayHello(t);
    if (net != 0xFF && t >= netAt) sayNetwork(t);
    while (capturing && txLen < active->batch && sizeof tx - txLen >= ROOM && sendOne()) {}
}

// --- the host ---

void Probe::forget() {
    for (uint8_t i = 0; i < PORTS; i++) uarts[i].clear();
    edges.clear();
    // Where each input got to. One that is still cut off from last time keeps its place.
    const AnalogRing::View v = analog.view();
    if (!cutInputs) analogEnd = expand(v.at);
    for (uint8_t i = 0; i < CH; i++) {
        if (!(sentInputs & ~cutInputs & 1u << i)) continue;
        const int32_t turns = (int64_t)(expand(v.time(next[i])) - analogEnd) / (int32_t)TURN_TICKS;
        reached[i] = (int16_t)(turns < -32768 ? -32768 : turns > 32767 ? 32767 : turns);
    }
    cutInputs = sentInputs;
    analog.clear();
    for (uint8_t i = 0; i < CH; i++) next[i] = analog.freed;
    for (uint8_t i = 0; i < STREAMS; i++) cut[i] = sent[i];
}

// The host is gone. Where each stream got to has to be noted now, not when the next one comes.
void Probe::leave() {
    active = nullptr;
    forget();
}

// A new host. What nobody was there to take is a hole of unknown size.
void Probe::start(Link *with) {
    active = with;
    asked = false;
    capturing = true;
    helloAt = netAt = 0;
    txAt = 0;
    tx[0] = 0; // ends whatever was on its way before
    txLen = 1;
    forget();
}

void Probe::accepted() {
    parsers[1].len = 0;
    if (!onCable()) start(network);
}

void Probe::command(Link *from, uint8_t *rx, uint8_t len, uint64_t t) {
    uint8_t in = 0, out = 0;
    while (in < len) {
        const uint8_t code = rx[in++];
        if (in + code - 1 > len) return;
        for (uint8_t k = 1; k < code; k++) rx[out++] = rx[in++];
        if (code < 0xFF && in < len) rx[out++] = 0;
    }
    if (out < 18 || rx[0] != BB_MAGIC_V1) return;
    uint16_t crc = 0xFFFF;
    for (uint8_t i = 0; i < out - 2; i++) crc = crcByte(crc, rx[i]);
    if (crc != (uint16_t)(rx[out - 2] | (uint16_t)rx[out - 1] << 8)) return;

    // The cable wins: whoever holds it has the board on the desk.
    if (from == cable) {
        heard = t;
        if (active != cable) start(cable);
    }
    const uint8_t *body = rx + 16, size = out - 18;
    switch (rx[1]) {
    case BB_TYPE_HELLO_REQ: helloAt = 0; break;
    case BB_TYPE_SYNC_REQ:
        if (size != 8) break;
        memcpy(token, body, 8);
        askedAt = t;
        asked = true;
        break;
    case BB_TYPE_CAPTURE:
        if (size < 1) break;
        if ((body[0] != 0) != capturing) forget();
        capturing = body[0];
        break;
    case BB_TYPE_UART_CONFIG: {
        if (size < 4 || rx[2] >= PORTS) break;
        const uint32_t b = (uint32_t)body[3] << 24 | (uint32_t)body[2] << 16 | (uint16_t)(body[1] << 8) | body[0];
        if (b < 300 || b > 1000000) break;
        setUartBaud(rx[2], b);
        baud[rx[2]] = b;
        helloAt = 0;
        break;
    }
    }
}

void Probe::listen(Link *from, Parser &p) {
    uint8_t in[32];
    const int got = from->read(in, sizeof in);
    if (got <= 0) return;
    const uint64_t t = now();
    for (int i = 0; i < got; i++) {
        if (in[i]) {
            // Too long for any command meant for us: count on, but do not keep it.
            if (p.len < sizeof p.buf) p.buf[p.len] = in[i];
            if (p.len < 0xFF) p.len++;
        } else {
            if (p.len && p.len <= sizeof p.buf) command(from, p.buf, p.len, t);
            p.len = 0;
        }
    }
}

void Probe::run() {
    const uint64_t t = now();
    listen(cable, parsers[0]);
    if (onCable() && t > heard + SILENCE) leave();
    if (!active && network->connected()) start(network);
    if (active && active == network) {
        if (!network->connected()) {
            leave();
            return;
        }
        listen(network, parsers[1]);
    }
    if (!active) return;
    if (txAt == txLen) fill();
    if (txAt < txLen) txAt += active->write(tx + txAt, txLen - txAt);
}

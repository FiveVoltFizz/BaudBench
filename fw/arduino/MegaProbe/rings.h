// What interrupts fill and the main loop empties. Nothing is dropped silently: each item
// knows how much was lost just before it.
//
// Indices are single bytes, which an 8-bit chip reads and writes in one go.
#pragma once
#include "board.h"

template <class T, size_t N> constexpr size_t countOf(const T (&)[N]) { return N; }
const uint8_t PORTS = countOf(UART_NAMES), LINE_COUNT = countOf(LINES), CH = countOf(ANALOG);
static_assert(PORTS <= 3, "the Mega has three spare serial receivers");
static_assert(LINE_COUNT <= 8, "at most eight logic lines");
static_assert(CH <= 16, "the Mega has sixteen analog inputs");

struct Edge {
    uint32_t t;
    uint8_t state;
};
struct EdgeRing {
    static const uint8_t SIZE = 128;
    Edge q[SIZE];
    volatile uint8_t head = 0, tail = 0;
    uint8_t sent = 0, seen = 0;
    uint16_t lost = 0;
    // One change in the ring can follow a hole. Until it is taken out, a new hole stays open.
    volatile bool marked = false;
    uint8_t mark = 0;
    uint16_t hole = 0;
    // The next sample has to be stored even if nothing changed.
    volatile bool due = true;

    // From the interrupt. When the ring is full it keeps trying, so the final state
    // always gets through.
    inline __attribute__((always_inline)) void sample(uint8_t s) {
        if (s == sent && !due) return;
        store(s, stamp());
    }
    void store(uint8_t s, uint32_t t) {
        const uint8_t next = (head + 1) & (SIZE - 1);
        if (next == tail || (lost && marked)) {
            if (s != seen && lost < 0xFFFF) lost++;
            seen = s;
            due = true;
            return;
        }
        q[head].t = t;
        q[head].state = s;
        if (lost) {
            mark = head;
            hole = lost;
            marked = true;
            lost = 0;
        }
        head = next;
        sent = seen = s;
        due = false;
    }
    void clear() {
        Lock l;
        tail = head;
        lost = 0;
        marked = false;
        due = true;
    }
};

// Bytes that followed each other without a pause.
struct Chunk {
    uint32_t start, end;
    uint8_t from, len, flags;
    uint16_t lost;
};
struct UartRing {
    static const uint8_t CHUNKS = 8, LONGEST = 96;
    uint8_t buf[256]; // indices wrap by themselves
    volatile uint8_t head = 0, tail = 0;
    Chunk q[CHUNKS];
    uint8_t qHead = 0, qTail = 0;
    uint16_t lost = 0;
    uint32_t charTicks = 0;
    uint16_t pause = 0; // the longest one inside a chunk
    // No room until the main loop takes something out. Dropping has to cost next to nothing:
    // if it took longer than storing, the main loop would never get its turn again.
    volatile bool full = false;

    // The chunk that is still growing. Its end is kept in halves, which are quick to compare.
    bool open = false;
    uint32_t start = 0;
    uint16_t endLow = 0, endHigh = 0, lostBefore = 0;
    uint8_t from = 0, len = 0, flags = 0;

    void setCharTicks(uint32_t t) {
        charTicks = t;
        pause = t > 0x7FFF ? 0xFFFF : (uint16_t)(2 * t);
    }
    uint32_t end() const { return (uint32_t)endHigh << 16 | endLow; }
    void close() {
        Chunk &c = q[qHead];
        c.start = start;
        c.end = end();
        c.from = from;
        c.len = len;
        c.flags = flags;
        c.lost = lostBefore;
        qHead = (qHead + 1) % CHUNKS;
        open = false;
    }
    // From the interrupt: a byte that ended at t. Nearly every byte of a busy line simply
    // follows the one before it, and there can be 35,000 of them per second.
    inline __attribute__((always_inline)) bool follows(uint8_t b, uint16_t low, uint16_t high) {
        const uint8_t h = head;
        if (!open || flags || len == LONGEST || high != endHigh || low < endLow) return false;
        if (low - endLow > pause || (uint8_t)(h + 1) == tail) return false;
        buf[h] = b;
        head = h + 1;
        len++;
        endLow = low;
        return true;
    }
    inline __attribute__((always_inline)) void drop() {
        const uint16_t l = lost + 1;
        if (l) lost = l;
    }
    void receive(uint8_t b, uint8_t status, uint32_t t) {
        if (full) return drop();
        if (!status && follows(b, (uint16_t)t, (uint16_t)(t >> 16))) return;
        if (open && (len == LONGEST || flags != status || t - end() > 2 * charTicks)) close();
        if ((uint8_t)(head + 1) == tail || (!open && (qHead + 1) % CHUNKS == qTail)) {
            if (open) close();
            full = true;
            drop();
            return;
        }
        if (!open) {
            start = t - charTicks;
            from = head;
            len = 0;
            flags = status;
            lostBefore = lost;
            lost = 0;
            open = true;
        }
        buf[head] = b;
        head = head + 1;
        len++;
        endLow = (uint16_t)t;
        endHigh = (uint16_t)(t >> 16);
    }
    // The oldest chunk, once it is long enough or a pause followed it.
    bool peek(Chunk &c) {
        {
            Lock l;
            if (qHead == qTail && open && (len == LONGEST || ticks() - end() > TICK_HZ / 500 + 3 * charTicks)) close();
            if (qHead == qTail) return false;
        }
        c = q[qTail];
        return true;
    }
    void release(const Chunk &c) {
        Lock l;
        tail = c.from + c.len;
        qTail = (qTail + 1) % CHUNKS;
        full = false;
    }
    void clear() {
        Lock l;
        tail = head;
        qTail = qHead;
        open = full = false;
        lost = 0;
    }
};

// 2 MHz ticks between two conversions. All inputs share the converter.
const uint16_t CONVERSION_TICKS = 250;
// A turn is one reading of each input.
const uint16_t TURN_TICKS = CONVERSION_TICKS * CH;

struct AnalogRing {
    // At most 2 KB of the chip's 8, and at least an eighth of a second with all inputs.
    static const uint8_t TURNS = CH > 8 ? 64 : 128;
    uint16_t raw[TURNS][CH];
    uint16_t *put = raw[0], *stop = raw[0] + CH;
    bool keep = true;       // the turn at hand gets stored
    bool old = false;       // it began before clear(), so it is nobody's loss
    uint32_t at = 0;        // when that turn began
    volatile uint16_t done = 0, freed = 0; // turns stored, and turns sent for every input
    uint16_t lost = 0;      // turns dropped since the last one stored
    // One turn in the ring can follow a hole. Until it is sent, a new hole stays open.
    volatile bool marked = false;
    uint16_t mark = 0, hole = 0;

    // From the interrupt: the inputs take turns.
    inline __attribute__((always_inline)) void add(uint16_t v) {
        uint16_t *p = put;
        if (keep) *p = v;
        put = ++p;
        if (p == stop) turn();
    }
    // A conversion began late, and so will all that follow.
    void slip() { at += CONVERSION_TICKS; }
    void turn() {
        at += TURN_TICKS;
        if (keep) done = done + 1;
        else if (!old && lost < 0xFFFF) lost++;
        old = false;
        keep = (uint16_t)(done - freed) < TURNS && !(lost && marked);
        if (keep && lost) {
            mark = done;
            hole = lost;
            marked = true;
            lost = 0;
        }
        put = raw[done % TURNS];
        stop = put + CH;
    }

    // What the main loop knows about the ring at one moment.
    struct View {
        uint32_t at;
        uint16_t done, lost, mark, hole;
        bool marked;
        bool beforeHole(uint16_t turn) const { return marked && (int16_t)(turn - mark) < 0; }
        uint32_t time(uint16_t turn) const {
            return at - (uint32_t)((uint16_t)(done - turn) + lost + (beforeHole(turn) ? hole : 0)) * TURN_TICKS;
        }
    };
    View view() {
        Lock l;
        return View{at, done, lost, mark, hole, marked};
    }
    void release(uint16_t upTo) {
        Lock l;
        freed = upTo;
        if (marked && (int16_t)(upTo - mark) > 0) marked = false;
    }
    void clear() {
        Lock l;
        freed = done;
        old = true;
        lost = 0;
        marked = false;
    }
};

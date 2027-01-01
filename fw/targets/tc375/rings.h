// What one core fills and another one empties, without either ever waiting. Nothing is
// dropped silently: each item knows how much was lost just before it.
#pragma once
#include "board.h"

// Everything written before is visible to the other cores before anything written after.
inline void fence() {
#if defined(__TRICORE__) || defined(__tricore__)
    __asm__ volatile("dsync" ::: "memory");
#else
    __sync_synchronize();
#endif
}

template <class T, size_t N> constexpr size_t countOf(const T (&)[N]) { return N; }
const uint8_t PORTS = countOf(UART_NAMES), LINE_COUNT = countOf(LINES), CH = countOf(ANALOG);
static_assert(PORTS <= 3, "the board has three spare serial receivers");
static_assert(LINE_COUNT <= 13, "at most thirteen logic lines");
static_assert(CH <= 16, "the board has sixteen analog inputs");

const uint32_t TICK_HZ = 100000000;
const uint32_t TURN_TICKS = TICK_HZ / ANALOG_HZ;

// One writer, one reader. Everything here starts as zeros, so none of it needs a constructor.
template <class T, uint32_t N> struct Ring {
    static_assert((N & (N - 1)) == 0, "a power of two");
    T q[N];
    volatile uint32_t head, tail;

    // For the writer.
    uint32_t room() const { return N - (head - tail); }
    bool push(const T &item) {
        const uint32_t h = head;
        if (h - tail == N) return false;
        q[h % N] = item;
        fence();
        head = h + 1;
        return true;
    }
    // For the reader.
    uint32_t count() const {
        const uint32_t n = head - tail;
        fence();
        return n;
    }
    const T &operator[](uint32_t i) const { return q[(tail + i) % N]; }
    void drop(uint32_t n) {
        fence();
        tail = tail + n;
    }
    void clear() { drop(count()); }
};

inline uint16_t few(uint32_t n) { return n > 0xFFFF ? 0xFFFF : (uint16_t)n; }

struct Edge {
    uint32_t t;
    uint16_t state, lost;
};
struct EdgeRing {
    Ring<Edge, 4096> ring;
    // The reader counts up when it needs to hear the state again, changed or not.
    volatile uint32_t wanted;
    uint32_t given, lost;
    uint16_t sent, seen;
    bool due;

    // When the ring is full it keeps trying, so the final state always gets through.
    void sample(uint16_t s, uint32_t t) {
        const uint32_t w = wanted;
        if (s == sent && !due && w == given) return;
        if (!ring.push(Edge{t, s, few(lost)})) {
            if (s != seen) lost++;
            seen = s;
            due = true;
            return;
        }
        sent = seen = s;
        given = w;
        lost = 0;
        due = false;
    }
};

struct Byte {
    uint32_t t; // when it ended
    uint8_t data, flags;
    uint16_t lost;
};
struct UartRing {
    Ring<Byte, 1024> ring;
    uint32_t lost;
    void receive(uint8_t data, uint8_t flags, uint32_t t) {
        if (ring.push(Byte{t, data, flags, few(lost)})) lost = 0;
        else lost++;
    }
};

// One reading of each analog input.
struct Turn {
    uint32_t t, lost;
    uint16_t raw[CH];
};
struct AnalogRing {
    Ring<Turn, 1024> ring;
    uint32_t lost, due;
    // Call with the time it is, and read the inputs into `next` when this says so. Turns are
    // evenly spaced: one that comes too late is a lost one, not a late one.
    bool isDue(uint32_t t) {
        if ((int32_t)(t - due) < 0) return false;
        while (t - due >= TURN_TICKS) {
            due += TURN_TICKS;
            lost++;
        }
        return true;
    }
    void add(Turn &next) {
        next.t = due;
        next.lost = lost;
        if (ring.push(next)) lost = 0;
        else lost++;
        due += TURN_TICKS;
    }
};

struct CanItem {
    uint32_t t; // when it was complete, or when the error was seen
    uint32_t id;
    uint8_t flags, len;
    uint16_t lost;
    uint8_t data[64];
};
struct CanRing {
    Ring<CanItem, 512> ring;
    uint32_t lost;
    void receive(CanItem &m) {
        m.lost = few(lost);
        if (ring.push(m)) lost = 0;
        else lost++;
    }
};

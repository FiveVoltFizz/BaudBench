// The probe without its hardware: turns the rings into frames for one host at a time,
// and answers what that host asks.
#pragma once
#include "rings.h"

struct Link {
    virtual bool connected() = 0;
    virtual int read(uint8_t *to, int most) = 0;
    // As many bytes as it takes without waiting.
    virtual int write(const uint8_t *from, int n) = 0;
    // Everything written is on its way.
    virtual bool idle() = 0;
    // How much to prepare at once. A cable wants little, or it would run dry meanwhile;
    // for a network, every piece costs extra.
    uint16_t batch = 0xFFFF;
};

const uint16_t ANALOG_BITS = 10;

class Probe {
public:
    EdgeRing edges;
    UartRing uarts[PORTS];
    AnalogRing analog;

    void begin(uint32_t bootId, const uint8_t id[8], Link *cable, Link *network);
    // Call it all the time. It never waits.
    void run();
    // Call when somebody new is on the network link.
    void accepted();
    void setNetwork(uint8_t state, const uint8_t ip[4]);
    // Nobody is listening, so this is a good time to do something slow.
    bool alone() const { return active == nullptr; }
    bool onCable() const { return active && active == cable; }

private:
    struct Parser {
        uint8_t buf[48];
        uint8_t len = 0;
    };
    Link *cable = nullptr, *network = nullptr, *active = nullptr;
    Parser parsers[2];
    uint32_t boot = 0;
    uint8_t uid[8];

    uint32_t last = 0, wraps = 0;
    uint64_t heard = 0, helloAt = 0, netAt = 0, askedAt = 0;
    uint8_t token[8];
    bool asked = false, capturing = true;
    uint32_t baud[PORTS];
    uint8_t net = 0xFF, ip[4];
    uint16_t seq = 0;

    // Streams 0 to PORTS - 1 are the consoles, then logic, then one per analog input.
    static const uint8_t LOGIC = PORTS, FIRST_ANALOG = PORTS + 1, STREAMS = PORTS + 1;
    uint64_t end[STREAMS];
    bool sent[STREAMS], cut[STREAMS];
    uint8_t turn = 0;  // whose frame is next

    static const uint8_t EACH = 32; // readings per analog frame
    uint8_t input = 0;              // next to look at
    uint16_t next[CH];              // the turn each of them goes on with
    uint16_t sentInputs = 0, cutInputs = 0;
    uint64_t analogEnd = 0;         // an input that was cut off ended at this time,
    int16_t reached[CH];            // give or take so many turns

    uint8_t tx[704];
    uint16_t txLen = 0, txAt = 0, frame = 0, n = 0;

    uint64_t now();
    uint64_t expand(uint32_t t);
    void listen(Link *from, Parser &p);
    void command(Link *from, uint8_t *rx, uint8_t len, uint64_t t);
    void start(Link *with);
    void forget();
    void leave();
    void fill();
    bool sendOne();

    void u8(uint8_t v);
    uint8_t *claim(uint16_t bytes);
    void le(uint32_t v, uint8_t bytes);
    void le64(uint64_t v);
    void str(const char *s);
    void open(uint8_t type, uint8_t channel, uint8_t flags, uint64_t t);
    void close();
    void sayHello(uint64_t t);
    void sayNetwork(uint64_t t);
    void gap(uint8_t channel, bool cutOff, uint32_t lost, uint64_t from, uint64_t t);
    bool sendUart(uint8_t i);
    bool sendEdges();
    bool sendAnalog();
    bool sendLevel();
    bool sendInput(uint8_t i, const AnalogRing::View &v);
};

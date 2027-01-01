// The probe without its hardware: turns the rings into frames for the app, and answers
// what the app asks. Runs on core 0. The other two cores only capture.
#pragma once
#include "bbench_protocol.h"
#include "rings.h"

// What the hardware provides. Time is free-running and wraps every 43 seconds.
uint32_t ticks();
void setUartBaud(uint8_t port, uint32_t baud);
void setCanBitrate(uint32_t bitrate);

const uint32_t ANALOG_BITS = 12;

struct Probe {
    // Filled by the other cores.
    EdgeRing edges;
    UartRing uarts[PORTS];
    AnalogRing analog;
    CanRing can;
    // The USB port, as bytes.
    Ring<uint8_t, 256> rx;
    Ring<uint8_t, 4096> tx;

    void begin(const uint8_t id[8]);
    // Call it all the time. It never waits.
    void run();

private:
    // Consoles come first, then logic, CAN, and one stream per analog input.
    static const uint8_t LOGIC = PORTS, CAN = PORTS + 1, FIRST_ANALOG = PORTS + 2, STREAMS = FIRST_ANALOG + CH;

    uint8_t uid[8], command_[48];
    uint32_t commandLen, boot, last, wraps;
    bool active, capturing, asked;
    uint64_t heard, helloAt, askedAt;
    uint8_t token[8];
    uint32_t baud[PORTS], bitrate;

    uint64_t end[STREAMS];
    bool sent[STREAMS], cut[STREAMS];
    uint8_t turn; // whose frame is next
    uint16_t level;
    bool levelKnown;
    // The turns now being sent, and the next input to send them for.
    uint32_t block;
    uint8_t input;

    uint8_t body[BB_MAX_PAYLOAD], wire[BB_MAX_WIRE];
    uint16_t seq, n;

    uint64_t now();
    uint64_t expand(uint32_t t);
    void listen(uint64_t t);
    void command(uint64_t t);
    void forget();
    bool sendOne();

    void u8(uint8_t v);
    void le(uint64_t v, uint8_t bytes);
    void varint(uint32_t v);
    void str(const char *s);
    void frame(uint8_t type, uint8_t channel, uint8_t flags, uint64_t t);
    void done(uint8_t channel, uint64_t t);
    void hello(uint64_t t);
    void gap(uint8_t channel, uint32_t lost, uint64_t t);
    bool sendUart(uint8_t i);
    bool sendEdges();
    bool sendLevel();
    bool sendCan();
    bool sendAnalog();
    uint64_t began(const CanItem &m);
};

// Bits on the wire from the start of a message to its end, with the stuff bits CAN adds:
// those at the nominal speed, and those at the speed of the data part.
struct WireBits {
    uint32_t nominal, fast;
};
WireBits wireBits(const CanItem &m);
// Bytes meant by a length code.
uint8_t canLength(uint8_t dlc, bool fd);

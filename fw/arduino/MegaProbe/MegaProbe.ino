// BaudBench probe for the Arduino Mega 2560: three serial receivers, eight logic lines and
// sixteen analog inputs, all for 5 V. It streams over USB, and over the network when
// an Ethernet shield is plugged in.
//
// Needs the Ethernet library (Tools > Manage Libraries). Pins and names are in board.h.
#include "capture.h"
#include "bbench_protocol.h"
#include <EEPROM.h>
#include <Ethernet.h>
#include <SPI.h>

Probe probe;

// The Arduino library handles the port byte by byte, and would spend more time on it than
// the chip has.
static struct {
    uint8_t out[256], in[64];
    volatile uint8_t outHead, outTail, inHead, inTail;
} usb;
ISR(USART0_UDRE_vect) {
    const uint8_t t = usb.outTail;
    UDR0 = usb.out[t];
    usb.outTail = t + 1;
    if ((uint8_t)(t + 1) == usb.outHead) UCSR0B &= ~_BV(UDRIE0);
}
ISR(USART0_RX_vect) {
    const uint8_t b = UDR0, h = usb.inHead, next = (h + 1) % sizeof usb.in;
    if (next == usb.inTail) return; // the checksum will tell
    usb.in[h] = b;
    usb.inHead = next;
}

struct Cable : Link {
    void begin() {
        batch = 1;
        UCSR0A = _BV(U2X0);
        UCSR0C = _BV(UCSZ01) | _BV(UCSZ00);
        UBRR0 = (uint16_t)((F_CPU / 4 / USB_BAUD - 1) / 2);
        UCSR0B = _BV(RXEN0) | _BV(TXEN0) | _BV(RXCIE0);
    }
    bool connected() override { return true; }
    int read(uint8_t *to, int most) override {
        int n = 0;
        while (n < most && usb.inTail != usb.inHead) {
            to[n++] = usb.in[usb.inTail];
            usb.inTail = (usb.inTail + 1) % sizeof usb.in;
        }
        return n;
    }
    int write(const uint8_t *from, int n) override {
        const uint8_t h = usb.outHead, room = usb.outTail - h - 1;
        if (n > room) n = room;
        if (!n) return 0;
        const int straight = n < 256 - h ? n : 256 - h;
        memcpy(usb.out + h, from, straight);
        memcpy(usb.out, from + straight, n - straight);
        Lock l;
        usb.outHead = h + (uint8_t)n;
        UCSR0B |= _BV(UDRIE0);
        return n;
    }
    bool idle() override { return usb.outTail == usb.outHead; }
} cable;

// The shield: a W5100, W5200 or W5500 on the SPI pins, with its chip select on pin 10.
struct Network : Link {
    EthernetServer server{PORT};
    EthernetClient client;
    bool present = false, online = false;
    bool leased = false; // not an address we gave ourselves
    uint8_t mac[6];
    uint32_t retryAt = 0, askedAt = 0, lookedAt = 0;

    void begin(const uint8_t uid[8]) {
        mac[0] = 0x02; // made up locally, not bought from the IEEE
        memcpy(mac + 1, uid, 5);
        pinMode(4, OUTPUT); // keeps the shield's SD card off the bus
        digitalWrite(4, HIGH);
        Ethernet.init(10);
        join();
        present = Ethernet.hardwareStatus() != EthernetNoHardware;
        if (!present) {
            // No shield, so give its pins back.
            SPI.end();
            const uint8_t pins[] = {4, 10, 50, 51, 52, 53};
            for (uint8_t p : pins) pinMode(p, INPUT);
        }
    }
    // Takes up to four seconds if nobody hands out addresses.
    void join() {
        online = Ethernet.linkStatus() != LinkOFF;
        if (Ethernet.hardwareStatus() == EthernetNoHardware) return;
        // The library leaves the old listener behind, and the chip has only a few sockets.
        const uint8_t sockets = Ethernet.hardwareStatus() == EthernetW5100 ? 4 : MAX_SOCK_NUM;
        for (uint8_t i = 0; i < sockets; i++) {
            EthernetClient c(i);
            c.setConnectionTimeout(5);
            c.stop();
        }
#if defined(STATIC_IP)
        leased = true;
        Ethernet.begin(mac, IPAddress(STATIC_IP));
#else
        leased = online && Ethernet.begin(mac, 4000, 1500);
        if (!leased) {
            const IPAddress self(169, 254, 1 + mac[4] % 254, mac[5]);
            Ethernet.begin(mac, self, self, IPAddress(0, 0, 0, 0), IPAddress(255, 255, 0, 0));
        }
#endif
        server.begin();
        retryAt = millis() + 60000; // for a better one, while nobody is connected
        report();
    }
    void report() {
        const IPAddress a = Ethernet.localIP();
        const uint8_t ip[4] = {a[0], a[1], a[2], a[3]};
        probe.setNetwork(online ? BB_NET_ONLINE : BB_NET_FAILED, ip);
    }
    void run() {
        if (!present) return;
        const uint32_t t = millis();
        if (probe.alone()) {
            // maintain() would ask again and again if there was no answer the first time.
            if (leased) Ethernet.maintain();
            else if (online && (int32_t)(t - retryAt) >= 0) join();
        }
        if (t - lookedAt > 1000) {
            lookedAt = t;
            const bool up = Ethernet.linkStatus() != LinkOFF;
            if (up != online) {
                online = up;
                retryAt = t;
                report();
            }
        }
        if (probe.onCable() && client) client.stop();
        // Asking the chip costs time that the data needs.
        if (t - askedAt < 20) return;
        askedAt = t;
        EthernetClient c = server.accept();
        if (!c) return;
        c.setConnectionTimeout(20);
        if (probe.onCable()) {
            c.stop();
            return;
        }
        // The newest host wins, because the last one may have vanished without a word.
        if (client) client.stop();
        client = c;
        probe.accepted();
    }
    bool connected() override { return present && client.connected(); }
    int read(uint8_t *to, int most) override { return client.available() > 0 ? client.read(to, most) : 0; }
    int write(const uint8_t *from, int n) override {
        const int room = client.availableForWrite();
        if (room < n) n = room;
        return n > 0 ? (int)client.write(from, n) : 0;
    }
    bool idle() override { return true; }
} network;

// The chip has no serial number, so it makes one up at its first start and keeps it at
// the end of the EEPROM. Memory that nobody has written yet holds noise, which also
// tells one start from the next.
static uint32_t noise() {
    extern uint8_t __heap_start;
    static uint32_t starts __attribute__((section(".noinit")));
    uint32_t h = 2166136261UL + ++starts;
    for (const uint8_t *p = &__heap_start; p < (const uint8_t *)SP; p++) h = (h ^ *p) * 16777619UL;
    return h;
}
static void identify(uint32_t seed, uint8_t uid[8]) {
    const int at = E2END - 11;
    static const char MARK[4] = {'B', 'B', 'i', 'd'};
    bool known = true;
    for (uint8_t i = 0; i < 4; i++) known &= EEPROM.read(at + i) == MARK[i];
    for (uint8_t i = 0; i < 8 && !known; i++) {
        seed = (seed ^ (seed >> 15)) * 2246822519UL + micros();
        EEPROM.update(at + 4 + i, (uint8_t)(seed >> 24));
    }
    for (uint8_t i = 0; i < 4; i++) EEPROM.update(at + i, MARK[i]);
    for (uint8_t i = 0; i < 8; i++) uid[i] = EEPROM.read(at + 4 + i);
}

void setup() {
    const uint32_t boot = noise();
    uint8_t uid[8];
    identify(boot, uid);
    cable.begin();
    probe.begin(boot, uid, &cable, &network);
    network.begin(uid);
    startCapture();
}

void loop() {
    network.run();
    probe.run();
}

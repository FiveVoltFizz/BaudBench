// The parts behind the macros in BaudBench.h. Use those instead.
#pragma once
#include <Arduino.h>
#include <stddef.h>
#include <stdint.h>

namespace baudbench {

// Where frames go. Called from one task only.
class Link {
public:
    virtual ~Link() {}
    // Look after the connection. True once for each new host.
    virtual bool accepted() = 0;
    // Whether anybody can be listening. On a cable only traffic tells.
    virtual bool connected() = 0;
    virtual int read(uint8_t *to, size_t n) = 0;
    // Takes what fits right now and returns how much that was.
    virtual size_t write(const uint8_t *from, size_t n) = 0;
    virtual bool isCable() const { return false; }
};

void begin(const char *name, Link *link);
void beginSerial(const char *name, Stream &port);
void loop();

uint8_t valueChannel(const char *name, float min, float max, const char *unit = "");
uint8_t stateChannel(const char *name);
void value(uint8_t channel, float v);
void state(uint8_t channel, bool on);
void enter(uint8_t channel);
void leave(uint8_t channel);
void log(const char *format, ...) __attribute__((format(printf, 1, 2)));

struct Scope {
    explicit Scope(uint8_t c) : channel(c) { enter(c); }
    ~Scope() { leave(channel); }
    Scope(const Scope &) = delete;
    Scope &operator=(const Scope &) = delete;
    const uint8_t channel;
};

// A template, so that the sketch's own network library is used and none is pulled
// into sketches that have no network.
template <class Server, class Client> class TcpLink : public Link {
public:
    explicit TcpLink(uint16_t port) : server(port) { server.begin(); }
    bool accepted() override {
        Client c = server.accept();
        if (!c) return false;
        // The newest host wins: the old one may have vanished without a word.
        client.stop();
        client = c;
        client.setNoDelay(true);
        return true;
    }
    bool connected() override { return client.connected(); }
    int read(uint8_t *to, size_t n) override {
        int waiting = client.available();
        if (waiting <= 0) return 0;
        return client.read(to, (size_t)waiting < n ? (size_t)waiting : n);
    }
    size_t write(const uint8_t *from, size_t n) override {
#if !defined(ESP32) // which cannot tell, but writes from a task of its own
        int room = client.availableForWrite();
        if (room <= 0) return 0;
        if ((size_t)room < n) n = (size_t)room;
#endif
        return client.write(from, n);
    }

private:
    Server server;
    Client client;
};

template <class Server, class Client> void beginTcp(const char *name, uint16_t port) {
    begin(name, new TcpLink<Server, Client>(port));
}

} // namespace baudbench

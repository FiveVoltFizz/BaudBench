// Just enough of an Arduino core to run the library on a computer. With ESP32
// defined it has tasks and spinlocks, otherwise it is as single-threaded as an ESP8266.
#pragma once
#include <arpa/inet.h>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <fcntl.h>
#include <mutex>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <random>
#include <string>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <thread>
#include <unistd.h>

inline uint64_t micros64() {
    using namespace std::chrono;
    static const auto boot = steady_clock::now();
    // Not zero: a real board has been up for a while, and its clock runs on its own.
    return 5000000 + (uint64_t)duration_cast<microseconds>(steady_clock::now() - boot).count();
}
inline void delayMicroseconds(unsigned us) {
    const uint64_t end = micros64() + us;
    while (micros64() < end) {}
}

struct EspClass {
    uint32_t random() { return std::random_device()(); }
    uint32_t getChipId() { return 0x00C0FFEE; }
    uint64_t getEfuseMac() { return 0x00C0FFEE; }
    std::string getResetReason() { return "Power On"; }
};
extern EspClass ESP;

struct Stream {
    virtual ~Stream() {}
    virtual int available() = 0;
    virtual int read() = 0;
    virtual int availableForWrite() = 0;
    virtual size_t write(const uint8_t *, size_t) = 0;
};

// Sockets with the interface of WiFiClient and WiFiServer.
class WiFiClient {
    int fd = -1;

public:
    WiFiClient(int fd = -1) : fd(fd) {}
    explicit operator bool() { return fd >= 0; }
    void setNoDelay(bool on) {
        int v = on;
        setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &v, sizeof v);
    }
    void stop() {
        if (fd >= 0) ::close(fd);
        fd = -1;
    }
    bool connected() {
        char c;
        if (fd < 0) return false;
        ssize_t n = recv(fd, &c, 1, MSG_PEEK | MSG_DONTWAIT);
        if (n == 0 || (n < 0 && errno != EAGAIN && errno != EWOULDBLOCK)) stop();
        return fd >= 0;
    }
    int available() {
        int n = 0;
        return fd >= 0 && ioctl(fd, FIONREAD, &n) == 0 ? n : 0;
    }
    int read(uint8_t *to, size_t n) { return (int)recv(fd, to, n, MSG_DONTWAIT); }
#if defined(ESP32)
    int availableForWrite() { return 0; } // as in the real one
#else
    int availableForWrite() {
        pollfd p = {fd, POLLOUT, 0};
        return fd >= 0 && poll(&p, 1, 0) == 1 && (p.revents & POLLOUT) ? 536 : 0;
    }
#endif
    size_t write(const uint8_t *from, size_t n) {
        ssize_t r = send(fd, from, n, 0);
        if (r < 0) stop();
        return r < 0 ? 0 : (size_t)r;
    }
};
class WiFiServer {
    int fd = -1;
    uint16_t port;

public:
    explicit WiFiServer(uint16_t port) : port(port) {}
    void begin() {
        fd = socket(AF_INET, SOCK_STREAM, 0);
        sockaddr_in a = {};
        a.sin_family = AF_INET;
        a.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
        a.sin_port = htons(port);
        socklen_t len = sizeof a;
        if (bind(fd, (sockaddr *)&a, sizeof a) || listen(fd, 2) || getsockname(fd, (sockaddr *)&a, &len)) {
            perror("listen");
            exit(1);
        }
        fcntl(fd, F_SETFL, O_NONBLOCK);
        // Port 0 means any free one, so the test has to be told.
        printf("%d\n", ntohs(a.sin_port));
        fflush(stdout);
    }
    WiFiClient accept() {
        int c = ::accept(fd, nullptr, nullptr);
        if (c >= 0) fcntl(c, F_SETFL, 0);
        return WiFiClient(c);
    }
};

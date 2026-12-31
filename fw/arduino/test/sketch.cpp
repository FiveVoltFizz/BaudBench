// The sketch that host/ingest-core/tests/arduino.rs runs and looks at.
#include <Arduino.h>
#include <BaudBench.h>
#include <math.h>
#include <signal.h>
#include <string.h>

EspClass ESP;

// A UART with a small FIFO, on a socket. The sketch also prints to it.
struct Uart : Stream {
    WiFiServer server{0};
    WiFiClient client;
    int available() override { return client.available(); }
    int read() override {
        uint8_t b;
        return client.read(&b, 1) == 1 ? b : -1;
    }
    int availableForWrite() override { return client.connected() ? 128 : 0; }
    size_t write(const uint8_t *p, size_t n) override { return client.write(p, n); }
};

int touched = 0;
int touch() { return ++touched; }

int main(int, char **argv) {
    signal(SIGPIPE, SIG_IGN);
    const bool cable = !strcmp(argv[1], "cable"), flood = !strcmp(argv[1], "flood");
    static Uart uart;
    (void)cable;

    BB_VALUE("early", touch(), 0, 10); // before BB_BEGIN
    BB_LOG("booting, %d%%", 100);
    if (cable) {
        uart.server.begin();
        BB_BEGIN("Bench sketch", uart);
    } else {
        BB_BEGIN_TCP(WiFiServer, WiFiClient, "Bench sketch", 0);
    }

    const uint64_t start = micros64();
    uint64_t next = start;
    for (uint32_t i = 0; micros64() - start < 20000000; i++) {
        while (micros64() < next) BB_LOOP();
        next += 10000;
        if (cable) {
            WiFiClient c = uart.server.accept();
            if (c) uart.client = c;
            if (i % 50 == 0 && uart.client) uart.client.write((const uint8_t *)"Hello from Serial\r\n", 19);
        }
        {
            BB_SCOPE("work");
            BB_SCOPE("inner");
            delayMicroseconds(2000);
        }
        BB_VALUE("wave", 5 * sin(i * 0.05), -5, 5, "V");
        BB_VALUE("heap", 250000 + i % 2, 0, 300000, "B");
        BB_VALUE("over", 20, 0, 10);
        BB_VALUE("maybe", i / 20 % 2 ? NAN : 3.0, 0, 10);
        BB_STATE("slow", i / 20 % 2);
        if (i % 20 == 0) BB_LOG("step %u", (unsigned)i);
        if (i > 100 && i <= 130) BB_VALUE("late", 7, 0, 10); // a name the first HELLO lacks
        if (flood && i % 100 == 50) {
            // Far more than the ring holds, and it ends high.
            for (int k = 0; k < 20001; k++) BB_STATE("burst", k % 2 == 0);
            BB_STATE("burst end", i / 100 % 2);
        }
    }
    printf("touched %d\n", touched);
}

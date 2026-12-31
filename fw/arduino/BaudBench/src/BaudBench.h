// BaudBench debug telemetry: variables, states, timings and logs of a running
// sketch, on the same timeline as your probes.
//
//   #define BAUDBENCH_DEBUG 1     // 0, or no line at all, for a release build
//   #include <BaudBench.h>
//
// With several source files, set it for all of them with the build flag
// -DBAUDBENCH_DEBUG=1 instead. When it is off, every BB_ macro disappears and its
// arguments are NOT evaluated: never put work the sketch needs inside one.
//
// Do not call these from an interrupt handler.
#pragma once

#ifndef BAUDBENCH_DEBUG
#define BAUDBENCH_DEBUG 0
#endif

#if BAUDBENCH_DEBUG
#include "BaudBenchCore.h"

// Call one of these once, in setup().
//   BB_BEGIN(name, port)   over a serial port you have already started
//   BB_BEGIN_WIFI(name)    on TCP port 7373. Call it after WiFi.begin()
//   BB_BEGIN_TCP(ServerType, ClientType, name, port)   any other network library
#define BB_BEGIN(name, serial) ::baudbench::beginSerial("" name, serial)
#define BB_BEGIN_WIFI(name) ::baudbench::beginTcp<WiFiServer, WiFiClient>("" name, 7373)
#define BB_BEGIN_TCP(Server, Client, name, port) ::baudbench::beginTcp<Server, Client>("" name, port)

// Call it in loop(). It sends what is waiting and never waits itself. On the ESP32
// a background task does this, and the call does nothing.
#define BB_LOOP() ::baudbench::loop()

// Names must be string literals. The same name anywhere is the same lane.
//
// A number, drawn as a trace: BB_VALUE("speed", rpm, 0, 6000, "rpm")
// The range sets the resolution (65,536 steps) and values outside are clipped.
// The unit is optional. "V" is also watched for sags.
#define BB_VALUE(name, number, ...) \
    do { \
        static const uint8_t bb_channel_ = ::baudbench::valueChannel("" name, __VA_ARGS__); \
        ::baudbench::value(bb_channel_, (float)(number)); \
    } while (0)

// Something that is on or off, drawn as a logic line.
#define BB_STATE(name, on) \
    do { \
        static const uint8_t bb_channel_ = ::baudbench::stateChannel("" name); \
        ::baudbench::state(bb_channel_, (on) ? true : false); \
    } while (0)

// High from here to the end of the enclosing block, so its width is the time taken.
#define BB_SCOPE(name) \
    static const uint8_t BB_JOIN_(bb_channel_, __LINE__) = ::baudbench::stateChannel("" name); \
    ::baudbench::Scope BB_JOIN_(bb_scope_, __LINE__)(BB_JOIN_(bb_channel_, __LINE__))

// A line of text, with printf formatting. At most 199 characters are kept.
#define BB_LOG(...) ::baudbench::log(__VA_ARGS__)

#define BB_JOIN_(a, b) BB_JOIN2_(a, b)
#define BB_JOIN2_(a, b) a##b

#else // Everything vanishes. sizeof and if (0) check the arguments without running them.

#define BB_BEGIN(name, serial) ((void)0)
#define BB_BEGIN_WIFI(name) ((void)0)
#define BB_BEGIN_TCP(Server, Client, name, port) ((void)0)
#define BB_LOOP() ((void)0)
#define BB_VALUE(name, number, ...) ((void)sizeof((float)(number)))
#define BB_STATE(name, on) ((void)sizeof((on) ? 1 : 0))
#define BB_SCOPE(name) ((void)0)
#define BB_LOG(...) do { if (0) ::baudbench::ignore(__VA_ARGS__); } while (0)

namespace baudbench {
__attribute__((format(printf, 1, 2))) inline void ignore(const char *, ...) {}
}
#endif

// The few things the rest needs from the chip. On a computer, the tests supply them.
#pragma once
#include <stddef.h>
#include <stdint.h>

#if defined(__AVR__)
#include <Arduino.h>
#include <avr/pgmspace.h>
#if !defined(__AVR_ATmega2560__)
#error "This firmware is for the Arduino Mega 2560. Choose it under Tools > Board."
#endif
struct Lock {
    uint8_t sreg = SREG;
    Lock() { cli(); }
    ~Lock() { SREG = sreg; }
};
extern const uint16_t CRC_TABLE[256] PROGMEM;
inline __attribute__((always_inline)) uint16_t crcByte(uint16_t crc, uint8_t b) {
    return crc << 8 ^ pgm_read_word(&CRC_TABLE[(uint8_t)(crc >> 8) ^ b]);
}
#else
#include "bbench_protocol.h"
struct Lock {
    Lock() {}
    ~Lock() {}
};
inline uint16_t crcByte(uint16_t crc, uint8_t b) { return bb_crc16(crc, &b, 1); }
enum { A0 = 54, A1, A2, A3, A4, A5, A6, A7, A8, A9, A10, A11, A12, A13, A14, A15 };
#endif

const uint32_t TICK_HZ = 2000000;
// Free-running, and wraps every 36 minutes. Safe to call from interrupts.
uint32_t ticks();
// The same from inside an interrupt, where nothing can come in between.
uint32_t stamp();
void setUartBaud(uint8_t port, uint32_t baud);

struct Analog {
    uint8_t pin;
    const char *name;
    bool watched;
    uint32_t top, bottom;
};
constexpr Analog rail(uint8_t pin, const char *name, uint32_t top = 0, uint32_t bottom = 1) {
    return Analog{pin, name, true, top, bottom};
}
constexpr Analog input(uint8_t pin, const char *name, uint32_t top = 0, uint32_t bottom = 1) {
    return Analog{pin, name, false, top, bottom};
}

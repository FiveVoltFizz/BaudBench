// The words board.h is written in.
#pragma once
#include <stddef.h>
#include <stdint.h>

enum AnalogPin : uint8_t { A0, A1, A2, A3, A4, A5, A6, A7, A8, A9, A10, A11, A12, A13, A14, A15 };

struct Analog {
    AnalogPin pin;
    const char *name;
    bool watched;
    uint32_t top, bottom;
};
constexpr Analog rail(AnalogPin pin, const char *name, uint32_t top = 0, uint32_t bottom = 1) {
    return Analog{pin, name, true, top, bottom};
}
constexpr Analog input(AnalogPin pin, const char *name, uint32_t top = 0, uint32_t bottom = 1) {
    return Analog{pin, name, false, top, bottom};
}

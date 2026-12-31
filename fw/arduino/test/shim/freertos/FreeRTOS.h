#pragma once
#include <Arduino.h>
// Not recursive, so that locking twice shows up as a hang.
struct portMUX_TYPE { std::mutex m; };
#define portMUX_INITIALIZER_UNLOCKED {}
#define portENTER_CRITICAL(p) (p)->m.lock()
#define portEXIT_CRITICAL(p) (p)->m.unlock()
#define pdMS_TO_TICKS(ms) (ms)

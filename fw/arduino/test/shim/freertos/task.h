#pragma once
#include "FreeRTOS.h"
inline void vTaskDelay(unsigned ms) { std::this_thread::sleep_for(std::chrono::milliseconds(ms)); }
inline int xTaskCreate(void (*f)(void *), const char *, unsigned, void *arg, int, void *) {
    std::thread(f, arg).detach();
    return 1;
}

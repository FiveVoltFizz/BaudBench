// BaudBench probe for the Hitex ShieldBuddy TC375 (KIT_A2G_TC375_ARD_SB): CAN and CAN FD,
// three serial receivers, up to thirteen logic lines and sixteen analog inputs, for 5 V
// signals. It streams over the board's USB port. Pins and names are in board.h.
#include "capture.h"
#include "Cpu/Std/IfxCpu.h"
#include "Scu/Std/IfxScuWdt.h"

Probe probe;
static volatile uint32_t ready;

static void waitForCore0() {
    IfxScuWdt_disableCpuWatchdog(IfxScuWdt_getCpuWatchdogPassword());
    while (!ready) {}
    fence();
}

extern "C" {
void core0_main(void) {
    IfxScuWdt_disableCpuWatchdog(IfxScuWdt_getCpuWatchdogPassword());
    IfxScuWdt_disableSafetyWatchdog(IfxScuWdt_getSafetyWatchdogPassword());
    static const uint8_t id[8] = {'T', 'C', '3', '7', '5', 'S', 'B', 0};
    probe.begin(id);
    startCapture();
    fence();
    ready = 1;
    for (;;) probe.run();
}
void core1_main(void) {
    waitForCore0();
    watchLines();
}
void core2_main(void) {
    waitForCore0();
    watchPorts();
}
}

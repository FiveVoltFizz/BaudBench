// What is wired where. Edit this file to match your harness, then build again: names,
// ranges and dividers travel to the app, so nothing needs setting up there.
//
// Pins are named as they are printed on the ShieldBuddy. This is a 5 V board.
#pragma once
#include "inputs.h"

#define PROBE_NAME "ShieldBuddy TC375"

// Speed of the USB port. The app finds it by itself.
const uint32_t USB_BAUD = 2000000;

// Supply of the analog converter in millivolts, which every reading is compared with.
// Measure the 5V pin and put the result here.
const uint32_t SUPPLY_MV = 5000;

// Serial receivers: pin 0 (RX0), pin 15 (RX1) and pin 17 (RX2). Nothing here transmits.
const char *const UART_NAMES[] = {"uart0", "uart1", "uart2"};
const uint32_t UART_BAUD = 115200;

// CAN, on the two-pin header with the transceiver: pin 2 is CANH, pin 1 is CANL. The probe
// only listens. It never acknowledges a message, so the bus needs two other nodes.
#define CAN_NAME "can"
const uint32_t CAN_BITRATE = 500000;
// Speed of the data part of CAN FD messages. 0 is for a bus without CAN FD.
const uint32_t CAN_DATA_BITRATE = 2000000;

// Logic inputs, at most thirteen, in this order: pins 25, 27, 29, 31, 33, 35, 37, 39, then
// 26, 28, 30, 32, 34. High is above 2 V, so signals of 3.3 V work too. An unconnected line
// floats and chatters: ground it, or shorten the list.
const char *const LINES[] = {"D0", "D1", "D2", "D3", "D4", "D5", "D6", "D7"};

// Analog inputs, 0 to 5 V at the pin, each read this many times per second.
const uint32_t ANALOG_HZ = 2000;
// Any of A0 to A15. Each one is also a pin of something else, which has to stay free:
// A3 is pin 16, A14 and A15 are CANRX and CANTX.
//
//   rail(A0, "VDD")                 a supply up to 5 V, watched for sags
//   rail(A0, "VBAT", 30000, 10000)  the same through a divider: 30k to the supply, 10k to
//                                   ground, for up to 20 V
//   input(A4, "POT")                any other voltage, which is only drawn
const Analog ANALOG[] = {
    rail(A0, "RAIL0"), rail(A1, "RAIL1"), rail(A2, "RAIL2"), rail(A3, "RAIL3"),
    input(A4, "A4"),   input(A5, "A5"),   input(A6, "A6"),   input(A7, "A7"),
    input(A8, "A8"),   input(A9, "A9"),   input(A10, "A10"), input(A11, "A11"),
};

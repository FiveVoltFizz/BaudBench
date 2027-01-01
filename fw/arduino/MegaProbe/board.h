// What is wired where. Edit this file to match your harness, then upload again:
// names, ranges and dividers travel to the app, so nothing needs setting up there.
#pragma once
#include "platform.h"

#define PROBE_NAME "Mega probe"

// Speed of the USB port. The app finds it by itself.
const uint32_t USB_BAUD = 500000;

// Supply voltage in millivolts, which every analog reading is compared with. USB gives
// anything from 4600 to 5200: measure the 5V pin and put the result here.
const uint32_t SUPPLY_MV = 5000;

// Serial receivers: pin 19 (RX1), pin 17 (RX2) and pin 15 (RX3). Nothing here transmits.
const char *const UART_NAMES[] = {"uart1", "uart2", "uart3"};
const uint32_t UART_BAUD = 115200;

// Logic inputs from pin 22 upwards, at most eight of them (pins 22 to 29). They are
// looked at 20,000 times per second, so a pulse shorter than 50 us can be missed.
// An unconnected line floats and chatters: ground it, or shorten the list.
const char *const LINES[] = {"D0", "D1", "D2", "D3", "D4", "D5", "D6", "D7"};

// Analog inputs, 0 to 5 V at the pin. Take out the ones you do not use: 8,000 readings
// per second are shared by the whole list, and a pin left open shows a ghost of the one
// before it.
//
//   rail(A0, "VDD")                  a supply up to 5 V, watched for sags
//   rail(A0, "VIN", 20000, 10000)    the same through a divider: 20k to the supply, 10k
//                                    to ground, for up to 15 V
//   input(A4, "POT")                 any other voltage, which is only drawn
const Analog ANALOG[] = {
    rail(A0, "RAIL0"), rail(A1, "RAIL1"), rail(A2, "RAIL2"), rail(A3, "RAIL3"),
    input(A4, "A4"),   input(A5, "A5"),   input(A6, "A6"),   input(A7, "A7"),
    input(A8, "A8"),   input(A9, "A9"),   input(A10, "A10"), input(A11, "A11"),
    input(A12, "A12"), input(A13, "A13"), input(A14, "A14"), input(A15, "A15"),
};

// Ethernet shield, found by itself. It gets an address from your router, or if none
// answers, one from 169.254.x.x that works on a cable straight to a computer. For a
// fixed address, uncomment this:
// #define STATIC_IP 192, 168, 1, 50
const uint16_t PORT = 7373;

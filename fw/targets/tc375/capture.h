#pragma once
#include "probe.h"

extern Probe probe;
// Core 0, before the others start.
void startCapture();
// Cores 1 and 2, for ever.
void watchLines();
void watchPorts();

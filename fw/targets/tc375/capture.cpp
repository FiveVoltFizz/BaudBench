// Everything that touches the chip, by way of Infineon's drivers (iLLD). There are no
// interrupts: core 1 does nothing but look at the logic lines, and core 2 goes round the
// serial ports, CAN and the converter about once per microsecond. What they find gets its
// time from timer STM0, which all cores can read.
#include "capture.h"
#include "Asclin/Std/IfxAsclin.h"
#include "Can/Can/IfxCan_Can.h"
#include "Evadc/Adc/IfxEvadc_Adc.h"
#include "IfxStm_reg.h"
#include "Port/Std/IfxPort.h"

uint32_t ticks() { return MODULE_STM0.TIM0.U; }

// --- logic lines: port 0, bits 0 to 12 ---

void watchLines() {
    const uint32_t mask = (1u << LINE_COUNT) - 1;
    for (;;) {
        const uint16_t state = (uint16_t)(MODULE_P00.IN.U & mask);
        probe.edges.sample(state, ticks());
    }
}

// --- serial ports ---

static const IfxAsclin_Rx_In *const RX_PINS[] = {
    &IfxAsclin0_RXB_P15_3_IN, // pin 0
    &IfxAsclin1_RXA_P15_1_IN, // pin 15
    &IfxAsclin2_RXE_P33_8_IN, // pin 17
};
static Ifx_ASCLIN *const USB = &MODULE_ASCLIN3;

static void setSpeed(Ifx_ASCLIN *port, uint32_t baud) {
    // Sixteen looks at each bit, and the majority of three in its middle.
    IfxAsclin_setBitTiming(port, (float32)baud, IfxAsclin_OversamplingFactor_16, IfxAsclin_SamplePointPosition_9,
                           IfxAsclin_SamplesPerBit_three);
}
static void openPort(const IfxAsclin_Rx_In *rx, const IfxAsclin_Tx_Out *tx, uint32_t baud) {
    Ifx_ASCLIN *const port = rx->module;
    IfxAsclin_enableModule(port);
    IfxAsclin_setClockSource(port, IfxAsclin_ClockSource_noClock);
    IfxAsclin_setFrameMode(port, IfxAsclin_FrameMode_initialise);
    IfxAsclin_setPrescaler(port, 1);
    // The speed is worked out from the clock, so that has to run.
    IfxAsclin_setClockSource(port, IfxAsclin_ClockSource_ascFastClock);
    setSpeed(port, baud);
    IfxAsclin_setClockSource(port, IfxAsclin_ClockSource_noClock);
    IfxAsclin_setStopBit(port, IfxAsclin_StopBit_1);
    IfxAsclin_setDataLength(port, IfxAsclin_DataLength_8);
    IfxAsclin_setShiftDirection(port, IfxAsclin_ShiftDirection_lsbFirst);
    IfxAsclin_setRxFifoOutletWidth(port, IfxAsclin_RxFifoOutletWidth_1);
    IfxAsclin_setTxFifoInletWidth(port, IfxAsclin_TxFifoInletWidth_1);
    IfxAsclin_setFrameMode(port, IfxAsclin_FrameMode_asc);
    // A serial line rests high. The pull-up keeps one that is not connected from chattering.
    IfxAsclin_initRxPin(rx, IfxPort_InputMode_pullUp, IfxPort_PadDriver_ttlSpeed1);
    if (tx) IfxAsclin_initTxPin(tx, IfxPort_OutputMode_pushPull, IfxPort_PadDriver_cmosAutomotiveSpeed1);
    IfxAsclin_setClockSource(port, IfxAsclin_ClockSource_ascFastClock);
    IfxAsclin_enableRxFifoInlet(port, TRUE);
    IfxAsclin_enableTxFifoOutlet(port, TRUE);
    IfxAsclin_flushRxFifo(port);
    IfxAsclin_flushTxFifo(port);
}

static void watchPort(uint8_t i) {
    Ifx_ASCLIN *const port = RX_PINS[i]->module;
    while (IfxAsclin_getRxFifoFillLevel(port)) {
        const uint32_t t = ticks();
        Ifx_ASCLIN_FLAGS f;
        f.U = port->FLAGS.U;
        const uint8_t data = (uint8_t)IfxAsclin_readRxData(port);
        uint8_t flags = 0;
        if (f.B.FE || f.B.RFO) {
            if (f.B.FE) flags |= data ? BB_UART_FRAMING : BB_UART_BREAK;
            if (f.B.RFO) {
                flags |= BB_UART_OVERRUN;
                probe.uarts[i].lost++; // At least one. The hardware does not count them.
            }
            Ifx_ASCLIN_FLAGSCLEAR c;
            c.U = 0;
            c.B.FEC = f.B.FE;
            c.B.RFOC = f.B.RFO;
            port->FLAGSCLEAR.U = c.U;
        }
        probe.uarts[i].receive(data, flags, t);
    }
}
static void serveUsb() {
    while (IfxAsclin_getRxFifoFillLevel(USB)) {
        const uint8_t b = (uint8_t)IfxAsclin_readRxData(USB);
        probe.rx.push(b); // if it is full, the checksum will tell
    }
    uint32_t n = probe.tx.count();
    const uint32_t room = 16u - IfxAsclin_getTxFifoFillLevel(USB);
    if (n > room) n = room;
    for (; n; n--) {
        USB->TXDATA.U = probe.tx[0];
        probe.tx.drop(1);
    }
}

// --- CAN: node 0 of module 1, which the transceiver is wired to ---

static IfxCan_Can canModule;
static IfxCan_Can_Node canNode;
static IfxCan_Can_NodeConfig canConfig;

static void configureCan(uint32_t bitrate) {
    canConfig.baudRate.baudrate = bitrate;
    IfxCan_Can_initNode(&canNode, &canConfig);
    Ifx_CAN_N *const node = canNode.node;
    IfxCan_Node_enableConfigurationChange(node);
    IfxCan_Node_initRxPin(node, &IfxCan_RXD10C_P23_0_IN, IfxPort_InputMode_pullUp, IfxPort_PadDriver_cmosAutomotiveSpeed1);
    node->CCCR.B.MON = 1; // listen, and neither acknowledge nor complain
    IfxCan_Node_disableConfigurationChange(node);
}
static void startCan() {
    // The transmitter is never connected. Its pin stays high, which means silence.
    IfxPort_setPinHigh(&MODULE_P13, 0);
    IfxPort_setPinModeOutput(&MODULE_P13, 0, IfxPort_OutputMode_pushPull, IfxPort_OutputIdx_general);

    IfxCan_Can_Config module;
    IfxCan_Can_initModuleConfig(&module, &MODULE_CAN1);
    IfxCan_Can_initModule(&canModule, &module);
    IfxCan_Can_initNodeConfig(&canConfig, &canModule);
    canConfig.nodeId = IfxCan_NodeId_0;
    canConfig.frame.type = IfxCan_FrameType_receive;
    canConfig.frame.mode = CAN_DATA_BITRATE ? IfxCan_FrameMode_fdLongAndFast : IfxCan_FrameMode_standard;
    canConfig.fastBaudRate.baudrate = CAN_DATA_BITRATE;
    // No filters: whatever is on the bus goes into one queue of 64 messages.
    canConfig.filterConfig.messageIdLength = IfxCan_MessageIdLength_both;
    canConfig.filterConfig.standardListSize = 0;
    canConfig.filterConfig.extendedListSize = 0;
    canConfig.rxConfig.rxMode = IfxCan_RxMode_fifo0;
    canConfig.rxConfig.rxFifo0DataFieldSize = IfxCan_DataFieldSize_64;
    canConfig.rxConfig.rxFifo0Size = 64;
    canConfig.messageRAM.rxFifo0StartAddress = 0x100;
    canConfig.pins = NULL_PTR;
    configureCan(CAN_BITRATE);
}

static void watchCan() {
    Ifx_CAN_N *const node = canNode.node;
    if (IfxCan_Node_getRxFifo0FillLevel(node)) {
        static CanItem m;
        m.t = ticks();
        const IfxCan_RxBufferId at = IfxCan_Node_getRxFifo0GetIndex(node);
        Ifx_CAN_RXMSG *const from = IfxCan_Node_getRxFifo0ElementAddress(
            node, canNode.messageRAM.baseAddress, canNode.messageRAM.rxFifo0StartAddress, at);
        Ifx_CAN_R0 r0;
        Ifx_CAN_R1 r1;
        r0.U = from->R0.U;
        r1.U = from->R1.U;
        m.id = r0.B.XTD ? r0.B.ID : r0.B.ID >> 18;
        m.flags = 0;
        if (r0.B.XTD) m.flags |= BB_CAN_EXTENDED;
        if (r1.B.FDF) {
            m.flags |= BB_CAN_FD;
            if (r1.B.BRS) m.flags |= BB_CAN_RATE_SWITCH;
            if (r0.B.ESI) m.flags |= BB_CAN_PASSIVE;
        } else if (r0.B.RTR) {
            m.flags |= BB_CAN_REMOTE;
        }
        m.len = canLength((uint8_t)r1.B.DLC, r1.B.FDF);
        // The message memory can only be read in whole words.
        const volatile uint32_t *const words = (const volatile uint32_t *)from + 2;
        for (uint8_t i = 0; i < m.len; i++) m.data[i] = (uint8_t)(words[i / 4] >> i % 4 * 8);
        IfxCan_Node_setRxFifo0AcknowledgeIndex(node, at);
        if (node->IR.B.RF0L) {
            Ifx_CAN_N_IR clear; // writing a one clears a flag, and only that one
            clear.U = 0;
            clear.B.RF0L = 1;
            node->IR.U = clear.U;
            probe.can.lost++; // At least one. The hardware does not count them.
        }
        probe.can.receive(m);
    }
    // Reading the status also resets it: 0 is a good message, and 7 is nothing new.
    Ifx_CAN_N_PSR s;
    s.U = node->PSR.U;
    uint32_t error = s.B.LEC;
    if (error == 0 || error == 7) error = s.B.DLEC;
    if (error != 0 && error != 7) {
        static CanItem e;
        e.t = ticks();
        e.id = error; // the chip's numbers are those of the protocol
        e.flags = BB_CAN_ERROR;
        probe.can.receive(e);
    }
}

// --- analog inputs ---

struct Channel {
    uint8_t group, channel;
    // The digital pin on the same header pin. Its pull-up would bend the voltage.
    Ifx_P *port;
    uint8_t bit;
};
// In the order of AnalogPin, as the board's manual lists them.
static const Channel CHANNELS[16] = {
    {8, 7, &MODULE_P32, 3},  {8, 6, &MODULE_P32, 4},  {8, 5, &MODULE_P23, 1},  {8, 4, &MODULE_P33, 9},
    {3, 1, &MODULE_P10, 0},  {3, 0, &MODULE_P10, 7},  {2, 5, &MODULE_P14, 7},  {2, 4, &MODULE_P20, 6},
    {0, 3, &MODULE_P33, 6},  {0, 2, &MODULE_P22, 2},  {0, 1, &MODULE_P23, 5},  {0, 0, &MODULE_P23, 4},
    {8, 12, &MODULE_P20, 9}, {8, 13, &MODULE_P14, 8}, {8, 14, &MODULE_P20, 7}, {8, 15, &MODULE_P20, 8},
};
static const uint8_t GROUPS[] = {0, 2, 3, 8};
static IfxEvadc_Adc converter;
static IfxEvadc_Adc_Group groups[countOf(GROUPS)];
static IfxEvadc_Adc_Channel channels[CH];

// Each group goes through its inputs over and over, a few microseconds for a round. A
// reading is the latest result when its time has come.
static void startAnalog() {
    static IfxEvadc_Adc_Config module;
    IfxEvadc_Adc_initModuleConfig(&module, &MODULE_EVADC);
    IfxEvadc_Adc_initModule(&converter, &module);
    for (uint8_t g = 0; g < countOf(GROUPS); g++) {
        static IfxEvadc_Adc_GroupConfig group;
        IfxEvadc_Adc_initGroupConfig(&group, &converter);
        group.groupId = (IfxEvadc_GroupId)GROUPS[g];
        group.master = group.groupId;
        group.arbiter.requestSlotQueue0Enabled = TRUE;
        group.queueRequest[0].triggerConfig.gatingMode = IfxEvadc_GatingMode_always;
        // Calibrates all groups at once, so they all have to be there.
        group.startupCalibration = g + 1u == countOf(GROUPS);
        IfxEvadc_Adc_initGroup(&groups[g], &group);
    }
    for (uint8_t i = 0; i < CH; i++) {
        const Channel &c = CHANNELS[ANALOG[i].pin];
        IfxPort_setPinModeInput(c.port, c.bit, IfxPort_InputMode_noPullDevice);
        uint8_t g = 0;
        while (GROUPS[g] != c.group) g++;
        IfxEvadc_Adc_ChannelConfig channel;
        IfxEvadc_Adc_initChannelConfig(&channel, &groups[g]);
        channel.channelId = (IfxEvadc_ChannelId)c.channel;
        channel.resultRegister = (IfxEvadc_ChannelResult)c.channel;
        IfxEvadc_Adc_initChannel(&channels[i], &channel);
        IfxEvadc_Adc_addToQueue(&channels[i], IfxEvadc_RequestSource_queue0, IFXEVADC_QUEUE_REFILL);
    }
    for (uint8_t g = 0; g < countOf(GROUPS); g++) IfxEvadc_Adc_startQueue(&groups[g], IfxEvadc_RequestSource_queue0);
}

static void watchAnalog() {
    if (!probe.analog.isDue(ticks())) return;
    static Turn turn;
    for (uint8_t i = 0; i < CH; i++) turn.raw[i] = (uint16_t)(IfxEvadc_Adc_getResult(&channels[i]).B.RESULT & 0xFFF);
    probe.analog.add(turn);
}

// --- all together ---

// Core 0 asks for another speed, and core 2 sets it, because the ports are its own.
static volatile uint32_t newBaud[3], newBitrate;
void setUartBaud(uint8_t i, uint32_t baud) { newBaud[i] = baud; }
void setCanBitrate(uint32_t bitrate) { newBitrate = bitrate; }

void startCapture() {
    for (uint8_t i = 0; i < LINE_COUNT; i++) {
        IfxPort_setPinModeInput(&MODULE_P00, i, IfxPort_InputMode_noPullDevice);
        IfxPort_setPinPadDriver(&MODULE_P00, i, IfxPort_PadDriver_ttlSpeed1);
    }
    for (uint8_t i = 0; i < PORTS; i++) openPort(RX_PINS[i], NULL_PTR, UART_BAUD);
    openPort(&IfxAsclin3_RXD_P32_2_IN, &IfxAsclin3_TX_P15_7_OUT, USB_BAUD);
    startCan();
    startAnalog();
    probe.analog.due = ticks() + TURN_TICKS;
}

void watchPorts() {
    for (;;) {
        for (uint8_t i = 0; i < PORTS; i++) {
            if (const uint32_t baud = newBaud[i]) {
                newBaud[i] = 0;
                setSpeed(RX_PINS[i]->module, baud);
            }
            watchPort(i);
        }
        if (const uint32_t bitrate = newBitrate) {
            newBitrate = 0;
            configureCan(bitrate);
        }
        watchCan();
        watchAnalog();
        serveUsb();
    }
}

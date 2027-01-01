// Timer 1 is the clock for everything: it stamps every event, looks at the logic lines
// and starts every conversion, so readings are evenly spaced whatever else goes on.
#if defined(__AVR__)
#include "capture.h"
#include "bbench_protocol.h"

static const uint16_t LINE_TICKS = TICK_HZ / 20000;
static const uint8_t LINE_MASK = (uint8_t)((1u << LINE_COUNT) - 1);
static volatile uint16_t overflows;

ISR(TIMER1_OVF_vect) { overflows++; }

// CRC-16/CCITT. Working it out bit by bit took a tenth of the chip's time.
const uint16_t CRC_TABLE[256] PROGMEM = {
    0x0000, 0x1021, 0x2042, 0x3063, 0x4084, 0x50A5, 0x60C6, 0x70E7, 0x8108, 0x9129, 0xA14A, 0xB16B,
    0xC18C, 0xD1AD, 0xE1CE, 0xF1EF, 0x1231, 0x0210, 0x3273, 0x2252, 0x52B5, 0x4294, 0x72F7, 0x62D6,
    0x9339, 0x8318, 0xB37B, 0xA35A, 0xD3BD, 0xC39C, 0xF3FF, 0xE3DE, 0x2462, 0x3443, 0x0420, 0x1401,
    0x64E6, 0x74C7, 0x44A4, 0x5485, 0xA56A, 0xB54B, 0x8528, 0x9509, 0xE5EE, 0xF5CF, 0xC5AC, 0xD58D,
    0x3653, 0x2672, 0x1611, 0x0630, 0x76D7, 0x66F6, 0x5695, 0x46B4, 0xB75B, 0xA77A, 0x9719, 0x8738,
    0xF7DF, 0xE7FE, 0xD79D, 0xC7BC, 0x48C4, 0x58E5, 0x6886, 0x78A7, 0x0840, 0x1861, 0x2802, 0x3823,
    0xC9CC, 0xD9ED, 0xE98E, 0xF9AF, 0x8948, 0x9969, 0xA90A, 0xB92B, 0x5AF5, 0x4AD4, 0x7AB7, 0x6A96,
    0x1A71, 0x0A50, 0x3A33, 0x2A12, 0xDBFD, 0xCBDC, 0xFBBF, 0xEB9E, 0x9B79, 0x8B58, 0xBB3B, 0xAB1A,
    0x6CA6, 0x7C87, 0x4CE4, 0x5CC5, 0x2C22, 0x3C03, 0x0C60, 0x1C41, 0xEDAE, 0xFD8F, 0xCDEC, 0xDDCD,
    0xAD2A, 0xBD0B, 0x8D68, 0x9D49, 0x7E97, 0x6EB6, 0x5ED5, 0x4EF4, 0x3E13, 0x2E32, 0x1E51, 0x0E70,
    0xFF9F, 0xEFBE, 0xDFDD, 0xCFFC, 0xBF1B, 0xAF3A, 0x9F59, 0x8F78, 0x9188, 0x81A9, 0xB1CA, 0xA1EB,
    0xD10C, 0xC12D, 0xF14E, 0xE16F, 0x1080, 0x00A1, 0x30C2, 0x20E3, 0x5004, 0x4025, 0x7046, 0x6067,
    0x83B9, 0x9398, 0xA3FB, 0xB3DA, 0xC33D, 0xD31C, 0xE37F, 0xF35E, 0x02B1, 0x1290, 0x22F3, 0x32D2,
    0x4235, 0x5214, 0x6277, 0x7256, 0xB5EA, 0xA5CB, 0x95A8, 0x8589, 0xF56E, 0xE54F, 0xD52C, 0xC50D,
    0x34E2, 0x24C3, 0x14A0, 0x0481, 0x7466, 0x6447, 0x5424, 0x4405, 0xA7DB, 0xB7FA, 0x8799, 0x97B8,
    0xE75F, 0xF77E, 0xC71D, 0xD73C, 0x26D3, 0x36F2, 0x0691, 0x16B0, 0x6657, 0x7676, 0x4615, 0x5634,
    0xD94C, 0xC96D, 0xF90E, 0xE92F, 0x99C8, 0x89E9, 0xB98A, 0xA9AB, 0x5844, 0x4865, 0x7806, 0x6827,
    0x18C0, 0x08E1, 0x3882, 0x28A3, 0xCB7D, 0xDB5C, 0xEB3F, 0xFB1E, 0x8BF9, 0x9BD8, 0xABBB, 0xBB9A,
    0x4A75, 0x5A54, 0x6A37, 0x7A16, 0x0AF1, 0x1AD0, 0x2AB3, 0x3A92, 0xFD2E, 0xED0F, 0xDD6C, 0xCD4D,
    0xBDAA, 0xAD8B, 0x9DE8, 0x8DC9, 0x7C26, 0x6C07, 0x5C64, 0x4C45, 0x3CA2, 0x2C83, 0x1CE0, 0x0CC1,
    0xEF1F, 0xFF3E, 0xCF5D, 0xDF7C, 0xAF9B, 0xBFBA, 0x8FD9, 0x9FF8, 0x6E17, 0x7E36, 0x4E55, 0x5E74,
    0x2E93, 0x3EB2, 0x0ED1, 0x1EF0,
};

uint32_t stamp() {
    const uint16_t low = TCNT1;
    uint16_t high = overflows;
    // It wrapped, and the interrupt that counts it has not run yet.
    if ((TIFR1 & _BV(TOV1)) && low < 0x8000) high++;
    return (uint32_t)high << 16 | low;
}
uint32_t ticks() {
    Lock l;
    return stamp();
}

ISR(TIMER1_COMPA_vect) {
    probe.edges.sample(PINA & LINE_MASK);
    uint16_t due = OCR1A + LINE_TICKS;
    // Held up for too long: waiting for this time would mean a full turn of the timer.
    if ((int16_t)(due - TCNT1) < 4) due = TCNT1 + LINE_TICKS;
    OCR1A = due;
}

static uint8_t lowMux[CH], highMux[CH];
static uint8_t selected;

static inline __attribute__((always_inline)) void selectInput(uint8_t i) {
    selected = i;
    ADMUX = lowMux[i];
    ADCSRB = highMux[i];
}

// A conversion takes 54 of its 125 us. The input for the next one is selected right away
// and has the rest of the time to settle.
ISR(ADC_vect) {
    probe.analog.add(ADC);
    selectInput(selected + 1 == CH ? 0 : selected + 1);
    uint16_t due = OCR1B + CONVERSION_TICKS;
    while ((int16_t)(due - TCNT1) < 4) {
        due += CONVERSION_TICKS;
        probe.analog.slip();
    }
    OCR1B = due;
    TIFR1 = _BV(OCF1B); // arms the trigger again
}

struct Receiver {
    volatile uint8_t &a, &b, &c;
    volatile uint16_t &rate;
};
static Receiver receiver(uint8_t i) {
    if (i == 0) return {UCSR1A, UCSR1B, UCSR1C, UBRR1};
    if (i == 1) return {UCSR2A, UCSR2B, UCSR2C, UBRR2};
    return {UCSR3A, UCSR3B, UCSR3C, UBRR3};
}

static const uint8_t TROUBLE = _BV(FE1) | _BV(DOR1) | _BV(UPE1);
static __attribute__((noinline)) void otherByte(uint8_t i, uint8_t status, uint8_t data) {
    UartRing &u = probe.uarts[i];
    uint8_t flags = 0;
    if (status & TROUBLE) {
        if (status & _BV(FE1)) flags |= data ? BB_UART_FRAMING : BB_UART_BREAK;
        if (status & _BV(UPE1)) flags |= BB_UART_PARITY;
        if (status & _BV(DOR1)) {
            flags |= BB_UART_OVERRUN;
            u.lost++; // At least one. The hardware does not count them.
        }
    }
    u.receive(data, flags, stamp());
}
static inline __attribute__((always_inline)) void onByte(uint8_t i, uint8_t status, uint8_t data) {
    if (i >= PORTS) return;
    // A wrap of the timer that is not counted yet makes low smaller, which ends the short way.
    if (probe.uarts[i].full) return probe.uarts[i].drop();
    const uint16_t low = TCNT1;
    if (!(status & TROUBLE) && probe.uarts[i].follows(data, low, overflows)) return;
    otherByte(i, status, data);
}
// The status has to be read before the data.
ISR(USART1_RX_vect) { const uint8_t s = UCSR1A; onByte(0, s, UDR1); }
ISR(USART2_RX_vect) { const uint8_t s = UCSR2A; onByte(1, s, UDR2); }
ISR(USART3_RX_vect) { const uint8_t s = UCSR3A; onByte(2, s, UDR3); }

void setUartBaud(uint8_t i, uint32_t baud) {
    const Receiver r = receiver(i);
    Lock l;
    r.a = _BV(U2X1);
    r.c = _BV(UCSZ11) | _BV(UCSZ10);
    r.rate = (uint16_t)((F_CPU / 4 / baud - 1) / 2);
    r.b = _BV(RXEN1) | _BV(RXCIE1); // the transmitter stays off
    probe.uarts[i].setCharTicks((10 * TICK_HZ + baud / 2) / baud);
}

void startCapture() {
    DDRA = PORTA = 0; // inputs, and no pull-ups
    // The Arduino core has used this timer for PWM: stop it and forget what it counted.
    TCCR1B = 0;
    TCCR1A = 0;
    TCNT1 = 0;
    TIFR1 = _BV(TOV1) | _BV(OCF1A) | _BV(OCF1B);
    TCCR1B = _BV(CS11); // 16 MHz / 8
    for (uint8_t i = 0; i < CH; i++) {
        const uint8_t pin = ANALOG[i].pin - A0;
        lowMux[i] = _BV(REFS0) | (pin & 7);
        highMux[i] = (pin & 8 ? _BV(MUX5) : 0) | _BV(ADTS2) | _BV(ADTS0); // start on OCR1B
        // No digital input on pins that sit between the levels.
        if (pin & 8) DIDR2 |= _BV(pin & 7);
        else DIDR0 |= _BV(pin);
    }
    selectInput(0);
    Lock l;
    OCR1A = TCNT1 + LINE_TICKS;
    OCR1B = TCNT1 + CONVERSION_TICKS;
    probe.analog.at = stamp() + CONVERSION_TICKS;
    // The old values may have matched already, and only a flag that rises starts a conversion.
    TIFR1 = _BV(OCF1A) | _BV(OCF1B);
    TIMSK1 = _BV(TOIE1) | _BV(OCIE1A);
    // 250 kHz converter clock.
    ADCSRA = _BV(ADEN) | _BV(ADATE) | _BV(ADIF) | _BV(ADIE) | _BV(ADPS2) | _BV(ADPS1);

    static const uint8_t rx[] = {19, 17, 15};
    for (uint8_t i = 0; i < PORTS; i++) {
        // A serial line rests high. This keeps one that is not connected from chattering.
        pinMode(rx[i], INPUT_PULLUP);
        setUartBaud(i, UART_BAUD);
    }
}
#endif

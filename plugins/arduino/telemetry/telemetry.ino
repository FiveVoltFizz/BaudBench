// Turns any Arduino-compatible board into a BaudBench source, without a library.
// Flash it, then connect to   serial:///dev/ttyUSB0?speaks=lines&baud=115200
//
// This is the quick way in: a few hundred readings per second. For exact edges and
// clock sync, use the firmware in fw/ or docs/porting.md.
//
// Keep every signal within the board's own supply voltage. See docs/board-safety.md.

const long BAUD = 115200;
const float VREF = 5.0;           // 3.3 on most 32-bit boards
const int STEPS = 1024;           // 4096 on most 32-bit boards
const int RAIL = A0;
const int LINES[] = {2, 3};       // digital inputs, first one is bit 0
const unsigned long EVERY = 5000; // microseconds between readings

void hello() {
  Serial.print(F("{\"hello\":{\"name\":\"Arduino\",\"clock_hz\":1000000,\"t\":"));
  Serial.print(micros());
  Serial.print(F(",\"streams\":["
                 "{\"kind\":\"analog\",\"name\":\"VDD\",\"unit\":\"V\",\"min\":0,\"max\":"));
  Serial.print(VREF);
  Serial.println(F("},{\"kind\":\"logic\",\"name\":\"pins\",\"lines\":[\"nRST\",\"READY\"]}]}}"));
}

void setup() {
  for (int pin : LINES) pinMode(pin, INPUT);
  Serial.begin(BAUD);
  hello();
}

void loop() {
  static unsigned long next = micros();
  // BaudBench sends {"do":"hello"} when it connects. Nothing else is sent to a board
  // that does not say "writable", so any line means the same.
  while (Serial.available()) {
    if (Serial.read() == '\n') hello();
  }
  if ((long)(micros() - next) < 0) return;
  next = micros() + EVERY;

  unsigned long t = micros();
  float volts = analogRead(RAIL) * VREF / STEPS;
  Serial.print(F("{\"stream\":\"VDD\",\"t\":"));
  Serial.print(t);
  Serial.print(F(",\"value\":"));
  Serial.print(volts, 3);
  Serial.println('}');

  t = micros();
  unsigned state = 0;
  for (unsigned i = 0; i < sizeof LINES / sizeof *LINES; i++) state |= digitalRead(LINES[i]) << i;
  Serial.print(F("{\"stream\":\"pins\",\"t\":"));
  Serial.print(t);
  Serial.print(F(",\"state\":"));
  Serial.print(state);
  Serial.println('}');
}

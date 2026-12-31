// A made-up motor controller that shows what it is doing on the BaudBench timeline.
//
// 1. Fill in your network, flash it, and read its address in the serial monitor.
// 2. In BaudBench, connect to   tcp://<address>:7373
// 3. For a release, set BAUDBENCH_DEBUG to 0: no telemetry and no open port are left.
//
// While debugging, anyone on the same network can read this data. There is no
// password and no encryption.

#define BAUDBENCH_DEBUG 1
#include <BaudBench.h>

#if defined(ESP32)
#include <WiFi.h>
#else
#include <ESP8266WiFi.h>
#endif

const char *SSID = "your network";
const char *PASSWORD = "your password";

float target = 0, speed = 0;

void control() {
  BB_SCOPE("control loop");
  speed += (target - speed) * 0.02;
  BB_VALUE("target", target, 0, 6000, "rpm");
  BB_VALUE("speed", speed, 0, 6000, "rpm");
}

void setup() {
  Serial.begin(115200);
  WiFi.mode(WIFI_STA);
  WiFi.begin(SSID, PASSWORD);
  BB_BEGIN_WIFI("Motor controller");
}

void loop() {
  static unsigned long nextStep = 0, nextControl = 0;
  static bool running = false, online = false;

  if (!online && WiFi.status() == WL_CONNECTED) {
    online = true;
    Serial.println(WiFi.localIP());
  }
  if ((long)(millis() - nextStep) >= 0) {
    nextStep = millis() + 3000;
    running = !running;
    target = running ? 4500 : 0;
    BB_STATE("motor on", running);
    BB_LOG("motor %s, target %.0f rpm", running ? "on" : "off", target);
  }
  if ((long)(millis() - nextControl) >= 0) {
    nextControl = millis() + 10;
    control();
  }
  BB_LOOP();
}

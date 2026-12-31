// Built without BAUDBENCH_DEBUG: nothing may be evaluated, and nothing may be left.
#include <BaudBench.h>

int touched = 0;
int touch() { return ++touched; }
struct Flags { unsigned on : 1; } flags = {1};

int main() {
    BB_BEGIN("secret name", Serial);
    BB_BEGIN_WIFI("secret name");
    BB_BEGIN_TCP(WiFiServer, WiFiClient, "secret name", 1);
    BB_SCOPE("secret name");
    if (touched) BB_VALUE("secret name", touch(), 0, 1);
    else BB_STATE("secret name", touch());
    BB_STATE("secret name", flags.on);
    const char *only = "x";
    BB_LOG("secret name %d %s", touch(), only);
    BB_LOOP();
    return touched;
}

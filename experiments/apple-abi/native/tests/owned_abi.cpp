#include "../shim/api.h"
extern "C" int getpid();

extern "C" int cestbon_apple_abi_probe(AppleAbiReport *report) {
    if (!report) return 1;
    *report = {1, static_cast<uint32_t>(getpid()), 1, 1, 1};
    return 0;
}

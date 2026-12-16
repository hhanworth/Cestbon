#include "api.h"
#include "import.h"

extern "C" int getpid();

namespace {
struct Message {
    imports::HttpMessage value{};
    Message() { imports::message_construct(&value); }
    ~Message() { imports::message_destroy(&value); }
    Message(const Message&) = delete;
    Message& operator=(const Message&) = delete;
};
}

extern "C" __attribute__((visibility("default"))) int cestbon_apple_abi_probe(AppleAbiReport* report) {
    if (!report) return 1;
    *report = {1, static_cast<uint32_t>(getpid()), 0, 0, 0};
    constexpr auto key_text = "X-Cestbon-ABI";
    constexpr auto value_text = "cestbon-native-android-cxx-roundtrip";
    try {
        imports::ScopedString key(key_text), value(value_text);
        report->string_roundtrip = imports::string_compare(&key.value, key_text) == 0
                                && imports::string_compare(&value.value, value_text) == 0;
        Message message;
        const bool before = imports::has_header(&message.value, &key.value, &value.value);
        imports::set_header(&message.value, &key.value, &value.value);
        report->http_header_roundtrip = !before && imports::has_header(&message.value, &key.value, &value.value);
        try { throw 7; } catch (int number) { report->exception_contained = number == 7; }
        return report->string_roundtrip && report->http_header_roundtrip && report->exception_contained ? 0 : 2;
    } catch (...) {
        return 3;
    }
}

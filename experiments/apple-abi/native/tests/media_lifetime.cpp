// 自有桩验证账户租约和曲目上下文的所有权，不加载 Apple 运行库。
#include <cassert>
#include <cstdlib>
#include <cstring>
#include "../shim/account.cpp"

namespace {
unsigned managers = 0;
unsigned requests = 0;
unsigned releases = 0;
unsigned destroyed = 0;
unsigned cleaned = 0;
unsigned certificates = 0;
bool granted = true;
bool transferring = false;
void* refreshing = nullptr;
char last_song[24]{};
extern "C" {
void create_lease_manager(void*, const EmptyFunction*, const EmptyFunction*) { ++managers; }
void destroy_lease_manager(void*) { ++destroyed; }
void release_lease_manager(void*) { assert(!refreshing); ++releases; }
bool request_lease(void*, const bool* interrupts) {
    assert(*interrupts == transferring);
    ++requests;
    return granted;
}
void refresh_lease_automatically(void* manager, const bool* enabled) {
    if (*enabled) {
        assert(granted && !refreshing);
        refreshing = manager;
    } else {
        assert(!refreshing || refreshing == manager);
        refreshing = nullptr;
    }
}
void* media_controller() { return nullptr; }
void media_certificate(imports::String* output, void*, const imports::String*) {
    ++certificates;
    imports::string_construct(output, "fixture-certificate");
}
void media_clean_song(void*, const imports::String* song) {
    ++cleaned;
    std::strcpy(last_song, text(song));
}
}
}
namespace imports {
extern "C" {
void config_construct(RequestContextConfig*) {}
void config_destroy(RequestContextConfig*) {}
void string_construct(String* output, const char* value) {
    const auto length = std::strlen(value);
    assert(length < sizeof(output->storage) - 1);
    std::memset(output, 0, sizeof(*output));
    output->storage[0] = static_cast<unsigned char>(length * 2);
    std::memcpy(output->storage + 1, value, length);
}
void string_destroy(String*) {}
void shared_pointer_release(void*) { std::abort(); }
}
}
extern "C" int renderer_close(void*) { std::abort(); }
int asset_close(void* request, bool cancel_pending) {
    *static_cast<bool*>(request) = cancel_pending;
    return 0;
}

int main() {
    AccountSession account;
    imports::ScopedString first_url("https://fixture/one"), second_url("https://fixture/two");
    assert(playback_certificate(account, nullptr, first_url.value));
    assert(playback_certificate(account, nullptr, first_url.value));
    assert(certificates == 1);
    assert(playback_certificate(account, nullptr, second_url.value));
    assert(certificates == 2);
    auto* first = new MediaSession(1, &account, nullptr, nullptr);
    assert(first->acquire_lease());
    auto* next = new MediaSession(2, &account, nullptr, nullptr);
    assert(next->acquire_lease());
    assert(managers == 1 && requests == 1);
    assert(cestbon_account_close(&account) == -1);
    delete first;
    assert(releases == 0 && destroyed == 0);
    assert(cleaned == 1 && std::strcmp(last_song, "1") == 0);
    // 连续预加载和交接，始终有一首持有原租约，不能依赖切歌重新申请。
    for (uint64_t song = 3; song <= 6; ++song) {
        first = next;
        next = new MediaSession(song, &account, nullptr, nullptr);
        assert(next->acquire_lease());
        delete first;
        assert(refreshing == account.playback_lease->storage);
        assert(managers == 1 && requests == 1 && releases == 0);
    }
    delete next;
    assert(releases == 1 && destroyed == 1 && account.media == nullptr);
    assert(account.playback_lease == nullptr);

    first = new MediaSession(3, &account, nullptr, nullptr);
    assert(first->acquire_lease());
    next = new MediaSession(3, &account, nullptr, nullptr);
    assert(next->acquire_lease());
    bool cancelled_first = true, cancelled_next = false;
    first->asset_request = &cancelled_first;
    next->asset_request = &cancelled_next;
    const auto before = cleaned;
    delete first;
    assert(!cancelled_first && cleaned == before && releases == 1);
    delete next;
    assert(cancelled_next && cleaned == before + 1 && std::strcmp(last_song, "3") == 0);
    assert(releases == 2 && destroyed == 2);

    granted = false;
    first = new MediaSession(4, &account, nullptr, nullptr);
    assert(!first->acquire_lease());
    delete first;
    assert(account.playback_lease == nullptr && account.media == nullptr);
    granted = true;
    first = new MediaSession(4, &account, nullptr, nullptr);
    assert(first->acquire_lease());
    delete first;
    assert(managers == 4 && requests == 4 && releases == 4 && destroyed == 4);
    transferring = true;
    first = new MediaSession(5, &account, nullptr, nullptr);
    assert(first->acquire_lease(true));
    transferring = false;
    next = new MediaSession(6, &account, nullptr, nullptr);
    assert(next->acquire_lease());
    delete first;
    delete next;
    assert(requests == 5 && releases == 5);
}

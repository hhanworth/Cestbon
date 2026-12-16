// 自有响应验证异步资产回调、错误、认证分支和取消，不访问网络或账号。
#include <cassert>
#include <cstring>
#include <new>
#include "../shim/asset.cpp"

namespace {
struct Reply {
    int condition = 0;
    SharedPointer error{};
    unsigned char http[0x84]{};
    SharedPointer http_pointer{};
    SharedPointer url{};
    bool has_item = true;
    bool has_asset = true;
    explicit Reply(int code = 0, int http_status = 200) : condition(code) {
        if (code) error.object = &condition;
        std::memcpy(http + 0x80, &http_status, sizeof(http_status));
        http_pointer.object = http;
        url.object = this;
    }
};
Callback* pending = nullptr;
unsigned started = 0;
unsigned cancelled = 0;
extern "C" {
void* message_vtable[2]{};
const unsigned char void_type[1]{};
void asset_message_construct(void* object, const int64_t* song) {
    *static_cast<int64_t*>(object) = *song;
}
void message_interrupts(void*, bool interrupts) { assert(interrupts == (started == 5)); }
void get_asset(void*, const SharedPointer* message, const double* timeout, Function* callback) {
    assert(*static_cast<int64_t*>(message->object) == 42);
    assert(*timeout == 10.);
    assert(!pending);
    pending = callback->target->clone();
    ++started;
}
void cancel_assets(void*) { ++cancelled; }
const SharedPointer* response_error(const void* response) {
    return &static_cast<const Reply*>(response)->error;
}
const SharedPointer* response_url(const void* response) {
    return &static_cast<const Reply*>(response)->url;
}
const SharedPointer* underlying_response(const void* response) {
    return &static_cast<const Reply*>(response)->http_pointer;
}
void response_item(SharedPointer* output, const void* response, int64_t song) {
    assert(song == 42);
    if (static_cast<const Reply*>(response)->has_item) output->object = const_cast<void*>(response);
}
void item_asset(SharedPointer* output, const void* item, const String* flavor) {
    assert(flavor->storage[0] == 6 && std::memcmp(flavor->storage + 1, "HLS", 3) == 0);
    if (static_cast<const Reply*>(item)->has_asset) output->object = const_cast<void*>(item);
}
}
void complete(Reply& reply) {
    const SharedPointer response{&reply, nullptr};
    pending->invoke(response);
    delete pending;
    pending = nullptr;
}
}
namespace imports {
extern "C" {
void string_construct(String* output, const char* value) {
    const auto length = std::strlen(value);
    assert(length < sizeof(output->storage) - 1);
    std::memset(output, 0, sizeof(*output));
    output->storage[0] = static_cast<unsigned char>(length * 2);
    std::memcpy(output->storage + 1, value, length);
}
void string_destroy(String*) {}
void shared_pointer_release(void* owner) { ::operator delete(owner); }
}
}
int main() {
    int session = 0;
    const SharedPointer lease{&session, nullptr};
    void* request = nullptr;
    SharedPointer asset{};
    int32_t service = 0;
    assert(asset_start(&lease, 42, &request) == 0);
    assert(asset_poll(request, &asset, &service) == 0 && !asset.object);
    Reply success;
    complete(success);
    assert(asset_poll(request, &asset, &service) == 1 && asset.object == &success && service == 0);
    assert(asset_close(request, true) == 0 && cancelled == 0);
    assert(asset_start(&lease, 42, &request) == 0);
    assert(asset_close(request, true) == 0 && cancelled == 1);
    auto* late = pending;
    pending = nullptr;
    assert(asset_start(&lease, 42, &request) == 0);
    // 超时请求的晚到回调不能完成重试，也不能触发共享租约的第二次取消。
    late->invoke({&success, nullptr});
    delete late;
    assert(asset_poll(request, &asset, &service) == 0 && !asset.object);
    assert(asset_close(request, false) == 0 && cancelled == 1);
    complete(success);
    assert(asset_start(&lease, 42, &request) == 0);
    Reply auth(0, 403);
    complete(auth);
    assert(asset_poll(request, &asset, &service) == 2 && service == 403 && !asset.object);
    assert(asset_close(request, false) == 0 && cancelled == 1);
    assert(asset_start(&lease, 42, &request) == 0);
    Reply refused(102);
    complete(refused);
    assert(asset_poll(request, &asset, &service) == -4 && service == 102);
    assert(asset_close(request, false) == 0);
    assert(started == 5);
    assert(asset_start(&lease, 42, &request, true) == 0);
    complete(success);
    assert(asset_close(request, false) == 0);
}

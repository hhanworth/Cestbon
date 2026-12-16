#include "asset.h"

void* operator new(unsigned long, void* location) noexcept;

namespace {
using imports::SharedPointer;
using imports::String;
struct Function;
extern "C" {
void asset_message_construct(void*, const int64_t*) asm("_ZN17storeservicescore20PlaybackLeaseMessageC2ERKl");
void message_interrupts(void*, bool) asm("_ZN17storeservicescore20PlaybackLeaseMessage25setInterruptsOtherDevicesEb");
void get_asset(void*, const SharedPointer*, const double*, Function*)
    asm("_ZN17storeservicescore20PlaybackLeaseSession8getAssetERKNSt6__ndk110shared_ptrINS_20PlaybackLeaseMessageEEERKNS1_6chrono8durationIdNS1_5ratioILl1ELl1EEEEENS1_8functionIFvRKNS2_INS_21PlaybackLeaseResponseEEEEEE");
void cancel_assets(void*) asm("_ZN17storeservicescore20PlaybackLeaseSession22cancelAllAssetRequestsEv");
const SharedPointer* response_error(const void*) asm("_ZNK17storeservicescore16PlaybackResponse5errorEv");
const SharedPointer* response_url(const void*) asm("_ZNK17storeservicescore16PlaybackResponse8responseEv");
const SharedPointer* underlying_response(const void*) asm("_ZNK17storeservicescore11URLResponse18underlyingResponseEv");
void response_item(SharedPointer*, const void*, int64_t) asm("_ZNK17storeservicescore16PlaybackResponse21itemForItemIdentifierEl");
void item_asset(SharedPointer*, const void*, const String*)
    asm("_ZNK17storeservicescore12PlaybackItem14assetForFlavorERKNSt6__ndk112basic_stringIcNS1_11char_traitsIcEENS1_9allocatorIcEEEE");
void* allocate(unsigned long) asm("_Znwm");
extern void* message_vtable[] asm("_ZTVNSt6__ndk120__shared_ptr_emplaceIN17storeservicescore20PlaybackLeaseMessageENS_9allocatorIS2_EEEE");
extern const unsigned char void_type[] asm("_ZTIv");
}
struct Shared {
    SharedPointer value{};
    ~Shared() { if (value.owner) imports::shared_pointer_release(value.owner); }
    void retain(const SharedPointer& other) {
        value = other;
        if (value.owner) __atomic_add_fetch(static_cast<long*>(value.owner) + 1, 1, __ATOMIC_RELAXED);
    }
};
struct Result {
    unsigned references = 1;
    int ready = 0;
    Shared session;
    Shared response;
    void retain() { __atomic_add_fetch(&references, 1, __ATOMIC_RELAXED); }
    void release() { if (__atomic_sub_fetch(&references, 1, __ATOMIC_ACQ_REL) == 0) delete this; }
};
// 固定 libc++ 的函数对象 ABI。回调只交回响应，解析留给原生所有者线程。
class Callback {
    Result* result;
public:
    explicit Callback(Result* value) : result(value) { result->retain(); }
    virtual ~Callback() { result->release(); }
    virtual Callback* clone() const { return new Callback(result); }
    virtual void clone(void* storage) const { new (storage) Callback(result); }
    virtual void destroy() { this->~Callback(); }
    virtual void destroy_deallocate() { delete this; }
    virtual void invoke(const SharedPointer& response) {
        result->response.retain(response);
        __atomic_store_n(&result->ready, 1, __ATOMIC_RELEASE);
    }
    virtual const void* target(const void*) const { return nullptr; }
    virtual const void* target_type() const { return void_type; }
};
struct alignas(16) Function {
    unsigned char storage[32]{};
    Callback* target;
    explicit Function(Result* result) : target(new Callback(result)) {}
    ~Function() { if (target) target->destroy_deallocate(); }
};
struct Request {
    Result* result = new Result;
    uint64_t song;
    explicit Request(uint64_t id) : song(id) {}
    ~Request() { result->release(); }
};
int http_status(const void* response) {
    const auto* url = response_url(response);
    if (!url || !url->object) return 0;
    const auto* http = underlying_response(url->object);
    if (!http || !http->object) return 0;
    // 固定 wrapper 的资产响应分支从 HTTPMessage 的 0x80 读取状态码。
    return *reinterpret_cast<const int*>(static_cast<const unsigned char*>(http->object) + 0x80);
}
}
int asset_start(const SharedPointer* session, uint64_t song, void** output, bool transfer) {
    if (!session || !session->object || !song || !output) return -1;
    *output = nullptr;
    Request* request = nullptr;
    try {
        request = new Request(song);
        request->result->session.retain(*session);
        Shared message;
        // 固定 JNI 构造分配 0x40 字节，24 字节控制块之后是 PlaybackLeaseMessage。
        auto* memory = static_cast<unsigned char*>(allocate(0x40));
        for (unsigned i = 0; i < 0x40; ++i) memory[i] = 0;
        *reinterpret_cast<void***>(memory) = message_vtable + 2;
        message.value = {memory + 24, memory};
        const int64_t identifier = static_cast<int64_t>(song);
        asset_message_construct(message.value.object, &identifier);
        message_interrupts(message.value.object, transfer);
        Function callback(request->result);
        const double timeout = 10.;
        get_asset(session->object, &message.value, &timeout, &callback);
        *output = request;
        return 0;
    } catch (...) { delete request; return -2; }
}
int asset_poll(void* opaque, SharedPointer* output, int32_t* service) {
    if (!opaque || !output || !service) return -1;
    *output = {};
    *service = 0;
    try {
        auto& request = *static_cast<Request*>(opaque);
        if (!__atomic_load_n(&request.result->ready, __ATOMIC_ACQUIRE)) return 0;
        auto* response = request.result->response.value.object;
        if (!response) return -3;
        const int http = http_status(response);
        const auto* error = response_error(response);
        if (http == 401 || http == 403) { *service = http; return 2; }
        if (error && error->object) {
            // PlaybackResponse::error 返回 std::error_condition，首字段是数值错误码。
            *service = *static_cast<const int*>(error->object);
            return -4;
        }
        Shared item;
        response_item(&item.value, response, static_cast<int64_t>(request.song));
        if (!item.value.object) { *service = http; return -5; }
        imports::ScopedString hls("HLS");
        item_asset(output, item.value.object, &hls.value);
        return output->object ? 1 : -6;
    } catch (...) { return -7; }
}
int asset_close(void* opaque, bool cancel_pending) {
    auto* request = static_cast<Request*>(opaque);
    if (!request) return 0;
    int status = 0;
    try {
        auto* result = request->result;
        if (cancel_pending && !__atomic_load_n(&result->ready, __ATOMIC_ACQUIRE))
            cancel_assets(result->session.value.object);
    } catch (...) { status = -8; }
    delete request;
    return status;
}

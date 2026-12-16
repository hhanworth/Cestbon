#include "lyrics.h"

void* operator new(unsigned long, void* location) noexcept { return location; }

namespace {
using imports::SharedPointer;
using imports::String;
struct StringVector { const String *begin, *end, *capacity; };
struct Function;
extern "C" {
void make_bag_request(SharedPointer*, const SharedPointer*)
    asm("_ZNSt6__ndk110shared_ptrIN17storeservicescore13URLBagRequestEE11make_sharedIJRKNS0_INS1_14RequestContextEEEEEES3_DpOT_");
void run_bag_request(void*, double, Function*)
    asm("_ZN17storeservicescore13URLBagRequest19runAsyncWithTimeoutENSt6__ndk16chrono8durationIdNS1_5ratioILl1ELl1EEEEENS1_8functionIFvNS1_10shared_ptrINS_6URLBagEEEEEE");
void cancel_bag_request(void*) asm("_ZN17storeservicescore13URLBagRequest13cancelRequestEv");
void bag_dictionary(const void**, const void*, const String*)
    asm("_ZNK17storeservicescore6URLBag21dictionaryValueForKeyERKNSt6__ndk112basic_stringIcNS1_11char_traitsIcEENS1_9allocatorIcEEEE");
void dictionary_string(String*, const void**, const String*)
    asm("_ZN17storeservicescore6URLBag24stringInDictionaryForKeyEN13mediaplatform17CFRetainedPointerIPK14__CFDictionaryEERKNSt6__ndk112basic_stringIcNS7_11char_traitsIcEENS7_9allocatorIcEEEE");
void CFRelease(const void*);
void make_lyrics_request(SharedPointer*, const SharedPointer*, String*, const uint64_t*, const StringVector*)
    asm("_ZNSt6__ndk110shared_ptrI13LyricsRequestE11make_sharedIJRKNS0_IN17storeservicescore14RequestContextEEERNS_12basic_stringIcNS_11char_traitsIcEENS_9allocatorIcEEEERKmRKNS_6vectorISE_NSC_ISE_EEEEEEES2_DpOT_");
void run_lyrics_request(void*, Function*)
    asm("_ZN13LyricsRequest8runAsyncENSt6__ndk18functionIFvNS0_10shared_ptrI14LyricsResponseEEEEE");
void cancel_lyrics_request(void*) asm("_ZN13LyricsRequest13cancelRequestEv");
bool lyrics_succeeded(void*) asm("_ZN14LyricsResponse10didSucceedEv");
int lyrics_error(void*) asm("_ZN14LyricsResponse12getErrorCodeEv");
void lyrics_ttml(String*, void*) asm("_ZN14LyricsResponse7getTTMLEv");
void* memcpy(void*, const void*, unsigned long);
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
struct Dictionary {
    const void* value = nullptr;
    ~Dictionary() { if (value) CFRelease(value); }
};
struct NativeString {
    String value{};
    ~NativeString() { imports::string_destroy(&value); }
    unsigned long size() const {
        if (!(value.storage[0] & 1)) return value.storage[0] >> 1;
        return reinterpret_cast<const unsigned long*>(value.storage)[1];
    }
    const char* data() const {
        if (!(value.storage[0] & 1)) return reinterpret_cast<const char*>(value.storage + 1);
        return reinterpret_cast<const char* const*>(value.storage)[2];
    }
};
struct Result {
    unsigned references = 1;
    int ready = 0;
    Shared response;
    void retain() { __atomic_add_fetch(&references, 1, __ATOMIC_RELAXED); }
    void release() { if (__atomic_sub_fetch(&references, 1, __ATOMIC_ACQ_REL) == 0) delete this; }
};
// 固定 Android libc++ __function::__base 的虚表顺序。网络回调只交还 shared_ptr，
// TTML 提取与请求的后续调用均由原生所有者线程完成。
class Callback {
    Result* result;
public:
    explicit Callback(Result* value) : result(value) { result->retain(); }
    virtual ~Callback() { result->release(); }
    virtual Callback* clone() const { return new Callback(result); }
    virtual void clone(void* storage) const { new (storage) Callback(result); }
    virtual void destroy() { this->~Callback(); }
    virtual void destroy_deallocate() { delete this; }
    virtual void invoke(SharedPointer& response) {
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
    Shared context;
    Shared bag_request;
    Shared lyrics_request;
    Result* bag = new Result;
    Result* lyrics = new Result;
    NativeString ttml;
    uint64_t song;
    int phase = 0;
    int status = 0;
    explicit Request(uint64_t id) : song(id) {}
    ~Request() {
        if (bag_request.value.object) cancel_bag_request(bag_request.value.object);
        if (lyrics_request.value.object) cancel_lyrics_request(lyrics_request.value.object);
        bag->release();
        lyrics->release();
    }
};
constexpr unsigned long maximum_lyrics = 1024 * 1024;
}
int lyrics_start(const SharedPointer* context, uint64_t song, void** output) {
    if (!context || !context->object || !song || !output) return -1;
    *output = nullptr;
    Request* request = nullptr;
    try {
        request = new Request(song);
        request->context.retain(*context);
        make_bag_request(&request->bag_request.value, &request->context.value);
        if (!request->bag_request.value.object) { delete request; return -2; }
        Function callback(request->bag);
        run_bag_request(request->bag_request.value.object, 10., &callback);
        *output = request;
        return 0;
    } catch (...) { delete request; return -3; }
}
int lyrics_poll(void* opaque, char* output, uint32_t capacity, AppleLyricsReport* report) {
    if (!opaque || !report) return -1;
    *report = {};
    try {
        auto& request = *static_cast<Request*>(opaque);
        if (request.phase == 0 && __atomic_load_n(&request.bag->ready, __ATOMIC_ACQUIRE)) {
            const auto* bag = request.bag->response.value.object;
            if (!bag) return -4;
            NativeString url;
            Dictionary subscription;
            imports::ScopedString section("musicSubscription"), name("ttmlLyrics");
            bag_dictionary(&subscription.value, bag, &section.value);
            if (!subscription.value) return -5;
            dictionary_string(&url.value, &subscription.value, &name.value);
            if (!url.size()) return -5;
            imports::ScopedString language("zh-CN");
            const StringVector languages{&language.value, &language.value + 1, &language.value + 1};
            make_lyrics_request(&request.lyrics_request.value, &request.context.value,
                &url.value, &request.song, &languages);
            if (!request.lyrics_request.value.object) return -6;
            request.phase = 1;
            Function callback(request.lyrics);
            run_lyrics_request(request.lyrics_request.value.object, &callback);
        }
        if (request.phase == 1 && __atomic_load_n(&request.lyrics->ready, __ATOMIC_ACQUIRE)) {
            auto* response = request.lyrics->response.value.object;
            if (!response) return -7;
            if (!lyrics_succeeded(response)) {
                request.status = lyrics_error(response);
                if (!request.status) request.status = -7;
            } else lyrics_ttml(&request.ttml.value, response);
            if (request.ttml.size() > maximum_lyrics) return -8;
            request.phase = 2;
        }
        if (request.phase != 2) return 0;
        report->done = 1;
        report->status = request.status;
        report->length = static_cast<uint32_t>(request.ttml.size());
        if (capacity) {
            if (!output || capacity < report->length) return -9;
            memcpy(output, request.ttml.data(), report->length);
        }
        return 0;
    } catch (...) { return -10; }
}
int lyrics_close(void* opaque) {
    try { delete static_cast<Request*>(opaque); return 0; }
    catch (...) { return -11; }
}

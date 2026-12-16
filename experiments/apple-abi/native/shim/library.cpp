#include "library.h"
#include "account_imports.h"
void *operator new(unsigned long, void *location) noexcept;
namespace {
using imports::SharedPointer;
using imports::String;
struct Function;
extern "C" {
void make_url_request(SharedPointer *, const SharedPointer *, const SharedPointer *) asm(
    "_ZNSt6__ndk110shared_ptrIN17storeservicescore10URLRequestEE11make_sharedIJRKNS0_"
    "IN13mediaplatform11HTTPMessageEEERKNS0_INS1_14RequestContextEEEEEES3_DpOT_");
void run_url_request(void *, double, Function *) asm(
    "_ZN17storeservicescore10URLRequest19runAsyncWithTimeoutENSt6__ndk16chrono8durationIdNS1_"
    "5ratioILl1ELl1EEEEENS1_8functionIFvNS1_10shared_ptrIN13mediaplatform11HTTPRequestEEEEEE");
void request_parameter(void *, const String *, const String *) asm(
    "_ZN17storeservicescore10URLRequest19setRequestParameterERKNSt6__ndk112basic_stringIcNS1_11char_"
    "traitsIcEENS1_9allocatorIcEEEES9_");
void cancel_url_request(void *) asm("_ZN17storeservicescore10URLRequest13cancelRequestEv");
const SharedPointer *
request_response(const void *) asm("_ZNK17storeservicescore10URLRequest8responseEv");
const SharedPointer *
underlying_response(const void *) asm("_ZNK17storeservicescore11URLResponse18underlyingResponseEv");
void construct_message(void *, String *,
                       String *) asm("_ZN13mediaplatform11HTTPMessageC2ENSt6__ndk112basic_stringIcNS1_"
                                     "11char_traitsIcEENS1_9allocatorIcEEEES7_");
void set_body(void *, char *, unsigned long) asm("_ZN13mediaplatform11HTTPMessage11setBodyDataEPcm");
void device_guid(SharedPointer *, void *) asm("_ZN17storeservicescore10DeviceGUID4guidEv");
const String *account_storefront(void *) asm("_ZNK17storeservicescore7Account20storeFrontIdentifierEv");
const char *data_bytes(const void *) asm("_ZNK13mediaplatform4Data5bytesEv");
unsigned long data_length(const void *) asm("_ZNK13mediaplatform4Data6lengthEv");
void *allocate(unsigned long) asm("_Znwm");
extern void *message_vtable[] asm(
    "_ZTVNSt6__ndk120__shared_ptr_emplaceIN13mediaplatform11HTTPMessageENS_9allocatorIS2_EEEE");
extern const unsigned char void_type[] asm("_ZTIv");
unsigned long strlen(const char *);
int snprintf(char *, unsigned long, const char *, ...);
void *memcpy(void *, const void *, unsigned long);
}
struct Shared {
    SharedPointer value{};
    ~Shared() {
        if (value.owner)
            imports::shared_pointer_release(value.owner);
    }
    void retain(const SharedPointer &other) {
        value = other;
        if (value.owner)
            __atomic_add_fetch(static_cast<long *>(value.owner) + 1, 1, __ATOMIC_RELAXED);
    }
};
struct Result {
    unsigned references = 1;
    int ready = 0;
    Shared response;
    void retain() {
        __atomic_add_fetch(&references, 1, __ATOMIC_RELAXED);
    }
    void release() {
        if (__atomic_sub_fetch(&references, 1, __ATOMIC_ACQ_REL) == 0)
            delete this;
    }
};
// 固定 Android libc++ __function::__base 的虚表顺序。网络回调只交还 shared_ptr，
// 授权响应的读取与请求的后续调用均由原生所有者线程完成。
class Callback {
    Result *result;

  public:
    explicit Callback(Result *value) : result(value) {
        result->retain();
    }
    virtual ~Callback() {
        result->release();
    }
    virtual Callback *clone() const {
        return new Callback(result);
    }
    virtual void clone(void *storage) const {
        new (storage) Callback(result);
    }
    virtual void destroy() {
        this->~Callback();
    }
    virtual void destroy_deallocate() {
        delete this;
    }
    // std::function 按值传入非平凡 shared_ptr，固定 ABI 使用调用方临时对象地址。
    virtual void invoke(SharedPointer &response) {
        result->response.retain(response);
        __atomic_store_n(&result->ready, 1, __ATOMIC_RELEASE);
    }
    virtual const void *target(const void *) const {
        return nullptr;
    }
    virtual const void *target_type() const {
        return void_type;
    }
};
struct alignas(16) Function {
    unsigned char storage[32]{};
    Callback *target;
    explicit Function(Result *result) : target(new Callback(result)) {}
    ~Function() {
        if (target)
            target->destroy_deallocate();
    }
};
struct Request {
    Shared context;
    Shared request;
    Result *result = new Result;
    ~Request() {
        if (request.value.object)
            cancel_url_request(request.value.object);
        result->release();
    }
};
void header(void *message, const char *name, const char *value) {
    imports::ScopedString key(name), content(value);
    imports::set_header(static_cast<imports::HttpMessage *>(message), &key.value, &content.value);
}
} // namespace
int library_access_start(const SharedPointer *context, const char *assertion, uint64_t accepted,
                         void **output) {
    if (!context || !context->object || !assertion || !output)
        return -1;
    *output = nullptr;
    const auto token_length = strlen(assertion);
    if (token_length > 16384)
        return -1;
    for (unsigned long i = 0; i < token_length; ++i) {
        const auto c = assertion[i];
        if (!((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '-' ||
              c == '_' || c == '.'))
            return -1;
    }
    Request *request = nullptr;
    try {
        Shared account;
        imports::request_context_account(&account.value,
                                         static_cast<const imports::RequestContext *>(context->object));
        if (!account.value.object)
            return -21;
        Shared device, guid;
        imports::device_instance(&device.value);
        if (!device.value.object)
            return -22;
        device_guid(&guid.value, device.value.object);
        if (!guid.value.object)
            return -23;
        const auto guid_length = data_length(guid.value.object);
        if (!guid_length || guid_length > 256)
            return -24;
        const auto *guid_bytes = data_bytes(guid.value.object);
        if (!guid_bytes)
            return -25;
        char guid_text[1537]{};
        unsigned written = 0;
        constexpr char hex[] = "0123456789abcdef";
        // DeviceGUID 返回 Data 中的文本，保留原生身份并对 JSON 字符作转义。
        for (unsigned long i = 0; i < guid_length && guid_bytes[i]; ++i) {
            const auto value = static_cast<unsigned char>(guid_bytes[i]);
            if (value < 32 || value == '\"' || value == '\\') {
                guid_text[written++] = '\\';
                guid_text[written++] = 'u';
                guid_text[written++] = '0';
                guid_text[written++] = '0';
                guid_text[written++] = hex[value >> 4];
                guid_text[written++] = hex[value & 15];
            } else
                guid_text[written++] = static_cast<char>(value);
        }
        if (!written)
            return -26;
        const char *id = guid_text;
        char body[18432]{};
        const int length =
            snprintf(body, sizeof(body),
                     "{\"guid\":\"%s\",\"assertion\":\"%s\",\"tcc-acceptance-date\":\"%llu\"}", id,
                     assertion, static_cast<unsigned long long>(accepted));
        if (length <= 0 || static_cast<unsigned>(length) >= sizeof(body))
            return -3;
        Shared message;
        // 固定库的 HTTPMessage 控制块为 24 字节，实例与控制块合计 0xa0。
        auto *memory = static_cast<unsigned char *>(allocate(0xa0));
        for (unsigned i = 0; i < 0xa0; ++i)
            memory[i] = 0;
        *reinterpret_cast<void ***>(memory) = message_vtable + 2;
        message.value = {memory + 24, memory};
        imports::ScopedString url(
            token_length ? "https://play.itunes.apple.com/WebObjects/MZPlay.woa/wa/createMusicToken"
                         : "https://sf-api-token-service.itunes.apple.com/apiToken"),
            method(token_length ? "POST" : "GET");
        construct_message(message.value.object, &url.value, &method.value);
        header(message.value.object, "Content-Type", "application/json; charset=UTF-8");
        header(message.value.object, "Expect", "");
        header(message.value.object, "X-Apple-Requesting-Bundle-Id", "com.apple.android.music");
        // 与 AccountSession 的固定客户端版本配置一致。
        header(message.value.object, "X-Apple-Requesting-Bundle-Version",
               "Music/5.0.2 Android/10 model/Pixel 8 build/7663314 (dt:66)");
        const auto *storefront = account_storefront(account.value.object);
        imports::ScopedString name("X-Apple-Store-Front");
        if (token_length && storefront)
            imports::set_header(static_cast<imports::HttpMessage *>(message.value.object), &name.value,
                                storefront);
        if (token_length)
            set_body(message.value.object, body, length);
        request = new Request;
        request->context.retain(*context);
        make_url_request(&request->request.value, &message.value, &request->context.value);
        if (!request->request.value.object) {
            delete request;
            return -4;
        }
        if (!token_length) {
            imports::ScopedString client_name("clientId"), client_value("musicAndroid"),
                version_name("version"), version_value("1");
            request_parameter(request->request.value.object, &client_name.value, &client_value.value);
            request_parameter(request->request.value.object, &version_name.value, &version_value.value);
        }
        Function callback(request->result);
        run_url_request(request->request.value.object, 20., &callback);
        *output = request;
        return 0;
    } catch (...) {
        delete request;
        return -5;
    }
}
int library_access_poll(void *opaque, char *output, uint32_t capacity,
                        AppleLibraryAccessReport *report) {
    if (!opaque || !report)
        return -1;
    *report = {};
    try {
        auto &request = *static_cast<Request *>(opaque);
        if (!__atomic_load_n(&request.result->ready, __ATOMIC_ACQUIRE))
            return 0;
        report->done = 1;
        const auto *response = request_response(request.request.value.object);
        if (!response || !response->object)
            return -6;
        const auto *http = underlying_response(response->object);
        if (!http || !http->object)
            return -6;
        const auto *bytes = static_cast<const unsigned char *>(http->object);
        report->status = *reinterpret_cast<const int *>(bytes + 0x80);
        auto *data = *reinterpret_cast<void *const *>(bytes + 0x30);
        if (!data)
            return 0;
        const auto length = data_length(data);
        if (length > 65536)
            return -7;
        report->length = static_cast<uint32_t>(length);
        if (capacity) {
            if (!output || capacity < length)
                return -8;
            memcpy(output, data_bytes(data), length);
        }
        return 0;
    } catch (...) {
        return -9;
    }
}
int library_access_close(void *opaque) {
    try {
        delete static_cast<Request *>(opaque);
        return 0;
    } catch (...) {
        return -10;
    }
}

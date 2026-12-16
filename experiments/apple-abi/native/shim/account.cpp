#include "api.h"
#include "lyrics.h"
#include "library.h"
#include "account_imports.h"
#include "renderer.h"
#include "asset.h"

namespace {
using namespace imports;
struct Shared {
    SharedPointer value{};
    ~Shared() { if (value.owner) shared_pointer_release(value.owner); }
    Shared() = default;
    Shared(const Shared&) = delete;
    Shared& operator=(const Shared&) = delete;
};
struct Configuration {
    RequestContextConfig value{};
    Configuration() { config_construct(&value); }
    ~Configuration() { config_destroy(&value); }
};
struct StoreResult {
    StoreError value{};
    ~StoreResult() { store_error_destroy(&value); }
};
struct LeaseManager;
struct MediaSession;
struct AccountSession {
    Configuration configuration;
    Shared context;
    Shared presentation;
    AppleAuthCallback callback = nullptr;
    void* callback_user = nullptr;
    int callback_error = 0;
    // 账户 FairPlay 上下文共享一份租约，换歌准备期间由所有媒体会话共同持有。
    LeaseManager* playback_lease = nullptr;
    MediaSession* media = nullptr;
    // 同一账户复用服务端公开证书，曲目许可仍由各自原生会话取得。
    String certificate_url{};
    String certificate{};
    ~AccountSession();
};
// 固定 Android libc++ 的空 std::function。分配入口把目标指针存放在
// 0x20，构造器通过该空指针识别没有回调的函数对象。
struct alignas(16) EmptyFunction { unsigned char storage[0x20]{}; void* target = nullptr; };
struct StringVector { const String* begin; const String* end; const String* capacity; };
extern "C" {
void configure_playback_context(const SharedPointer*)
    asm("_ZN21RequestContextManager9configureERKNSt6__ndk110shared_ptrIN17storeservicescore14RequestContextEEE");
void create_lease_manager(void*, const EmptyFunction*, const EmptyFunction*)
    asm("_ZN22SVPlaybackLeaseManagerC2ERKNSt6__ndk18functionIFvRKiEEERKNS1_IFvRKNS0_10shared_ptrIN17storeservicescore19StoreErrorConditionEEEEEE");
void destroy_lease_manager(void*) asm("_ZN22SVPlaybackLeaseManagerD1Ev");
void release_lease_manager(void*) asm("_ZN22SVPlaybackLeaseManager7releaseEv");
bool request_lease(void*, const bool*) asm("_ZN22SVPlaybackLeaseManager12requestLeaseERKb");
void refresh_lease_automatically(void*, const bool*)
    asm("_ZN22SVPlaybackLeaseManager25refreshLeaseAutomaticallyERKb");
void request_asset(SharedPointer*, void*, const uint64_t*, const StringVector*, const bool*)
    asm("_ZN22SVPlaybackLeaseManager12requestAssetERKmRKNSt6__ndk16vectorINS2_12basic_stringIcNS2_11char_traitsIcEENS2_9allocatorIcEEEENS7_IS9_EEEERKb");
bool valid_asset(const void*) asm("_ZNK23SVPlaybackAssetResponse13hasValidAssetEv");
const int* asset_error(const void*) asm("_ZNK23SVPlaybackAssetResponse9errorCodeEv");
const String* asset_protection_protocol(const void*)
    asm("_ZNK23SVPlaybackAssetResponse21keyServerProtocolTypeEv");
}
struct PlaybackContext {
    explicit PlaybackContext(const SharedPointer& context) { configure_playback_context(&context); }
    ~PlaybackContext() { const SharedPointer empty{}; configure_playback_context(&empty); }
};
struct LeaseManager {
    // 固定 JNI 分配入口以 0x10 字节构造租约管理器。
    alignas(16) unsigned char storage[0x10]{};
    LeaseManager() {
        const EmptyFunction callback;
        create_lease_manager(storage, &callback, &callback);
    }
    ~LeaseManager() {
        const bool refresh = false;
        refresh_lease_automatically(storage, &refresh);
        release_lease_manager(storage);
        destroy_lease_manager(storage);
    }
};
AccountSession::~AccountSession() {
    delete playback_lease;
    string_destroy(&certificate);
    string_destroy(&certificate_url);
}
// AuthenticateFlow is synchronous and owns every presentation request until its
// response. The Rust runtime admits one authentication at a time.
AccountSession* active = nullptr;
const char* text(const String* string) {
    if (!string) return "";
    if (!(string->storage[0] & 1)) return reinterpret_cast<const char*>(string->storage + 1);
    struct LongString { unsigned long capacity, length; const char* data; };
    return reinterpret_cast<const LongString*>(string)->data;
}
void erase(AppleAuthAnswer& answer) {
    volatile unsigned char* bytes = reinterpret_cast<volatile unsigned char*>(&answer);
    for (unsigned long i = 0; i < sizeof(answer); ++i) bytes[i] = 0;
}
void response(Shared& shared, unsigned long bytes, void** vtable, void (*construct)(void*)) {
    auto* memory = static_cast<unsigned char*>(native_new(bytes));
    for (unsigned long i = 0; i < bytes; ++i) memory[i] = 0;
    *reinterpret_cast<void***>(memory) = vtable + 2;
    shared.value = {memory + 24, memory};
    construct(shared.value.object);
}
void credentials(SharedPointer* request, SharedPointer*) {
    auto* session = active;
    if (!session || !request || !request->object) return;
    AppleAuthAnswer answer{};
    try {
        AppleAuthChallenge challenge{credential_second_factor(request->object) ? 1u : 0u,
            text(credential_title(request->object)), text(credential_message(request->object)), nullptr, 0};
        int cancelled = session->callback(session->callback_user, &challenge, &answer);
        Shared result;
        // The fixed library's __shared_ptr_emplace contains a 24-byte control
        // block and its 56-byte CredentialsResponse. Its vtable owns destruction.
        response(result, 80, credentials_vtable, credentials_construct);
        if (!cancelled) {
            ScopedString username(answer.username), password(answer.password);
            credentials_user(result.value.object, &username.value);
            credentials_password(result.value.object, &password.value);
            credentials_type(result.value.object, 2);
        }
        respond_credentials(session->presentation.value.object, &result.value);
    } catch (...) { session->callback_error = -3; }
    erase(answer);
}
void dialog(long id, SharedPointer* request, SharedPointer*) {
    auto* session = active;
    if (!session || !request || !request->object) return;
    AppleAuthAnswer answer{};
    try {
        const auto* buttons = dialog_buttons(request->object);
        const auto count = buttons ? buttons->end - buttons->begin : 0;
        const char* labels[32]{};
        if (count < 0 || count > 32) { session->callback_error = -4; return; }
        for (long i = 0; i < count; ++i) labels[i] = text(button_title(buttons->begin[i].object));
        AppleAuthChallenge challenge{2, text(dialog_title(request->object)), text(dialog_message(request->object)),
            labels, static_cast<uint32_t>(count)};
        int cancelled = session->callback(session->callback_user, &challenge, &answer);
        Shared result;
        // Fixed 24-byte control block plus 48-byte ProtocolDialogResponse.
        response(result, 72, dialog_vtable, dialog_construct);
        if (!cancelled && answer.choice >= 0 && answer.choice < count)
            dialog_select(result.value.object, &buttons->begin[answer.choice]);
        respond_dialog(session->presentation.value.object, &id, &result.value);
    } catch (...) { session->callback_error = -3; }
    erase(answer);
}
void profile(Configuration& configuration) {
    // Compatibility profile from the pinned wrapper. This is not an assertion
    // about the original APK version or the host's hardware.
    const char* values[] = {"Music", "5.0.2", "Android", "10", "Pixel 8", "7663314", "en-US", "en-US"};
    void (*setters[])(RequestContextConfig*, const String*) = {
        config_ClientIdentifier, config_VersionIdentifier, config_PlatformIdentifier,
        config_ProductVersion, config_DeviceModel, config_BuildVersion,
        config_LocaleIdentifier, config_LanguageIdentifier};
    for (unsigned i = 0; i < 8; ++i) { ScopedString value(values[i]); setters[i](&configuration.value, &value.value); }
}
}
extern "C" __attribute__((visibility("default")))
int cestbon_account_name(void* opaque, AppleAccountName* name) {
    if (!opaque || !name) return -1;
    *name = {};
    try {
        auto* session = static_cast<AccountSession*>(opaque);
        Shared account;
        request_context_account(&account.value, static_cast<RequestContext*>(session->context.value.object));
        const auto* profile = static_cast<const Account*>(account.value.object);
        if (!profile) return 0;
        auto copy = [](auto& dest, const char* src) {
            for (unsigned i = 0; i + 1 < sizeof(dest) && src[i]; ++i) dest[i] = src[i];
        };
        copy(name->given, text(account_first_name(profile)));
        copy(name->family, text(account_last_name(profile)));
        return 0;
    } catch (...) { return -3; }
}
extern "C" __attribute__((visibility("default")))
int cestbon_account_status(void* opaque, AppleAccountReport* report) {
    if (!opaque || !report) return -1;
    *report = {};
    try {
        auto* session = static_cast<AccountSession*>(opaque);
        Shared account;
        imports::request_context_account(&account.value,
            static_cast<imports::RequestContext*>(session->context.value.object));
        report->has_account = account.value.object != nullptr;
        return 0;
    } catch (...) { report->status = -3; return -3; }
}
extern "C" __attribute__((visibility("default")))
int cestbon_account_open(const char* directory, void** output, AppleAccountReport* report) {
    if (!directory || !output || !report) return -1;
    *output = nullptr; *report = {};
    AccountSession* session = nullptr;
    try {
        session = new AccountSession;
        ScopedString path(directory);
        config_set_base_directory(&session->configuration.value, &path.value);
        profile(session->configuration);
        make_request_context(&session->context.value, &path.value);
        auto* context = static_cast<RequestContext*>(session->context.value.object);
        const SharedPointer borrowed{&session->configuration.value, nullptr};
        StoreResult result;
        init_request_context(&result.value, context, &borrowed);
        report->status = *store_error_code(&result.value);
        if (report->status) { delete session; return -2; }
        context_fairplay_directory(context, &path.value);
        make_presentation(&session->presentation.value);
        presentation_credentials(session->presentation.value.object, credentials);
        presentation_dialog(session->presentation.value.object, dialog);
        context_presentation(context, &session->presentation.value);
        const int status = cestbon_account_status(session, report);
        if (status) { delete session; return status; }
        *output = session;
        return 0;
    } catch (...) { delete session; report->status = -3; return -3; }
}
extern "C" __attribute__((visibility("default")))
int cestbon_account_preflight() {
    try {
        Shared device;
        device_instance(&device.value);
        return device.value.object && device_configured(device.value.object);
    } catch (...) { return -3; }
}
extern "C" __attribute__((visibility("default")))
int cestbon_account_prepare_device(const char* identifier, int32_t* native_status) {
    if (!identifier || !native_status) return -1;
    *native_status = 0;
    try {
        Shared device;
        device_instance(&device.value);
        if (!device.value.object) return -2;
        if (device_configured(device.value.object)) return 0;
        ScopedString id(identifier), secondary("");
        *native_status = foothill_configure(&id.value);
        if (*native_status) return -2;
        // 固定客户端配置的设备 API 级别，与 libhybris 的 linker SDK 相互独立。
        const unsigned int client_api = 29;
        const bool android_client = true;
        StoreResult result;
        device_configure(&result.value, device.value.object, &id.value, &secondary.value,
            &client_api, &android_client);
        *native_status = *store_error_code(&result.value);
        return *native_status || !device_configured(device.value.object) ? -2 : 0;
    } catch (...) { return -3; }
}
extern "C" __attribute__((visibility("default")))
int cestbon_account_authenticate_detailed(void* opaque, AppleAuthCallback callback, void* user,
    AppleAuthenticationReport* report) {
    if (!opaque || !callback || !report || active) return -1;
    auto* session = static_cast<AccountSession*>(opaque);
    session->callback = callback; session->callback_user = user; session->callback_error = 0;
    active = session;
    int status = 0;
    int service_status = 0;
    char customer_message[sizeof(report->customer_message)]{};
    try {
        Shared flow;
        make_authentication(&flow.value, &session->context.value);
        authenticate(flow.value.object);
        auto* result = auth_response(flow.value.object);
        if (!result || !result->object) status = -2;
        else if (auth_response_type(result->object) != 6) {
            auto* error = auth_error(result->object);
            if (error && error->object) {
                const auto* condition = static_cast<const StoreError*>(error->object);
                status = *store_error_code(condition);
                service_status = *external_error_code(condition);
            }
            if (!status) status = -2;
            const char* message = text(auth_customer_message(result->object));
            for (unsigned i = 0; i + 1 < sizeof(customer_message) && message[i]; ++i) {
                customer_message[i] = message[i];
            }
        }
        if (session->callback_error) status = session->callback_error;
    } catch (...) { status = -3; }
    active = nullptr;
    session->callback = nullptr; session->callback_user = nullptr;
    const int inspected = cestbon_account_status(opaque, &report->account);
    report->account.status = status ? status : inspected;
    report->service_status = service_status;
    for (unsigned i = 0; i < sizeof(customer_message); ++i) {
        report->customer_message[i] = customer_message[i];
    }
    return report->account.status;
}
extern "C" __attribute__((visibility("default")))
int cestbon_account_close(void* opaque) {
    auto* account = static_cast<AccountSession*>(opaque);
    if (account && (account == active || account->media)) return -1;
    try { delete account; return 0; }
    catch (...) { return -3; }
}
extern "C" __attribute__((visibility("default")))
int cestbon_account_probe_asset_protocol(void* opaque, uint64_t song, AppleAssetProbeReport* report) {
    if (!opaque || !report || !song || active) return -1;
    *report = {};
    try {
        auto* session = static_cast<AccountSession*>(opaque);
        Shared account;
        request_context_account(&account.value,
            static_cast<RequestContext*>(session->context.value.object));
        if (!account.value.object) return -2;
        PlaybackContext context(session->context.value);
        LeaseManager lease;
        const bool interrupts_other_devices = false;
        if (!request_lease(lease.storage, &interrupts_other_devices)) return -5;
        const ScopedString hls("HLS");
        const StringVector formats{&hls.value, &hls.value + 1, &hls.value + 1};
        Shared asset;
        request_asset(&asset.value, lease.storage, &song, &formats, &interrupts_other_devices);
        if (!asset.value.object) return -3;
        report->has_asset = valid_asset(asset.value.object);
        if (report->has_asset) {
            const char* protocol = text(asset_protection_protocol(asset.value.object));
            for (unsigned i = 0; i + 1 < sizeof(report->protection_protocol) && protocol[i]; ++i) {
                report->protection_protocol[i] = protocol[i];
            }
        } else {
            report->service_status = *asset_error(asset.value.object);
        }
        return 0;
    } catch (...) { return -4; }
}

namespace {
extern "C" {
void media_url(String*, const void*) asm("_ZNK17storeservicescore13PlaybackAsset9URLStringEv");
void media_certificate_url(String*, const void*) asm("_ZNK17storeservicescore13PlaybackAsset13hlsKeyCertUrlEv");
void media_server_url(String*, const void*) asm("_ZNK17storeservicescore13PlaybackAsset15hlsKeyServerUrlEv");
void media_protocol(String*, const void*) asm("_ZNK17storeservicescore13PlaybackAsset24hlsKeyServerProtocolTypeEv");
bool media_authenticate(void*) asm("_ZN22SVPlaybackLeaseManager22_performAuthenticationEv");
void* media_controller() asm("_ZN21SVFootHillSessionCtrl8instanceEv");
void media_certificate(String*, void*, const String*)
    asm("_ZN21SVFootHillSessionCtrl10getFPSCertERKNSt6__ndk112basic_stringIcNS0_11char_traitsIcEENS0_9allocatorIcEEEE");
void media_session(SharedPointer*, void*, const String*, const String*, const String*, const String*,
    const String*, const String*, const String*)
    asm("_ZN21SVFootHillSessionCtrl22generateSessionContextERKNSt6__ndk112basic_stringIcNS0_11char_traitsIcEENS0_9allocatorIcEEEES8_S8_S8_S8_S8_S8_");
bool media_response_valid(const void*) asm("_ZNK14SVFootHillPKey11hasValidKeyEv");
void media_response_blob(String*, const void*) asm("_ZNK14SVFootHillPKey3ckcEv");
void media_clean_song(void*, const String*)
    asm("_ZN21SVFootHillSessionCtrl9cleanKeysERKNSt6__ndk112basic_stringIcNS0_11char_traitsIcEENS0_9allocatorIcEEEE");
int snprintf(char*, unsigned long, const char*, ...);
unsigned long strlen(const char*);
int strcmp(const char*, const char*);
}
struct MediaString {
    String value{};
    ~MediaString() { string_destroy(&value); }
};
const String* playback_certificate(AccountSession& account, void* controller, const String& url) {
    if (*text(&account.certificate) && strcmp(text(&account.certificate_url), text(&url)) == 0)
        return &account.certificate;
    MediaString certificate;
    media_certificate(&certificate.value, controller, &url);
    if (!*text(&certificate.value)) return nullptr;
    ScopedString name(text(&url));
    string_destroy(&account.certificate_url);
    account.certificate_url = name.value;
    name.value = {};
    string_destroy(&account.certificate);
    account.certificate = certificate.value;
    certificate.value = {};
    return &account.certificate;
}
struct MediaInteraction {
    AccountSession& account;
    MediaInteraction(AccountSession& session, AppleAuthCallback callback, void* user) : account(session) {
        account.callback = callback;
        account.callback_user = user;
        account.callback_error = 0;
        active = &account;
    }
    ~MediaInteraction() { active = nullptr; account.callback = nullptr; account.callback_user = nullptr; }
};
struct MediaSession {
    AccountSession* account;
    AppleAuthCallback callback;
    void* callback_user;
    Shared asset;
    MediaString certificate_url;
    MediaString server_url;
    MediaString protection_protocol;
    MediaString url;
    void* asset_request = nullptr;
    bool authentication_attempted = false;
    uint64_t song;
    MediaSession* next;
    void* renderer = nullptr;
    MediaString license;
    Shared license_response;
    MediaSession(uint64_t id, AccountSession* a, AppleAuthCallback c, void* u)
        : account(a), callback(c), callback_user(u), song(id), next(a->media) {
        account->media = this;
    }
    bool acquire_lease(bool transfer = false) {
        if (account->playback_lease) {
            return !transfer || request_lease(account->playback_lease->storage, &transfer);
        }
        account->playback_lease = new LeaseManager;
        auto* storage = account->playback_lease->storage;
        if (!request_lease(storage, &transfer)) return false;
        // 预加载会让相邻曲目一直共用租约。管理器默认不续期，由它按服务端租期刷新。
        const bool refresh = true;
        refresh_lease_automatically(storage, &refresh);
        return true;
    }
    int start_asset(bool transfer = false) {
        return asset_start(reinterpret_cast<const SharedPointer*>(account->playback_lease->storage),
            song, &asset_request, transfer);
    }
    ~MediaSession() {
        auto** current = &account->media;
        while (*current != this) current = &(*current)->next;
        *current = next;
        bool same_song = false;
        bool other_pending = false;
        for (auto* other = account->media; other; other = other->next) {
            same_song |= other->song == song;
            other_pending |= other->asset_request != nullptr;
        }
        if (asset_request) asset_close(asset_request, !other_pending);
        if (renderer) renderer_close(renderer);
        if (!same_song) {
            char id[24]{};
            snprintf(id, sizeof(id), "%llu", static_cast<unsigned long long>(song));
            ScopedString identifier(id);
            media_clean_song(media_controller(), &identifier.value);
        }
        if (!account->media) {
            delete account->playback_lease;
            account->playback_lease = nullptr;
        }
    }
};
int start_media(void* opaque, uint64_t song, AppleAuthCallback callback, void* user, void** output, bool transfer) {
    if (!opaque || !song || !callback || !output || active) return -1;
    *output = nullptr;
    MediaSession* media = nullptr;
    try {
        auto* account = static_cast<AccountSession*>(opaque);
        MediaInteraction interaction(*account, callback, user);
        Shared user_account;
        request_context_account(&user_account.value, static_cast<RequestContext*>(account->context.value.object));
        if (!user_account.value.object) return -2;
        configure_playback_context(&account->context.value);
        media = new MediaSession(song, account, callback, user);
        if (!media->acquire_lease(transfer)) { delete media; return -6; }
        const int status = media->start_asset(transfer);
        if (status) { delete media; return status; }
        *output = media;
        return 0;
    } catch (...) { delete media; return -5; }
}
}
extern "C" __attribute__((visibility("default")))
int cestbon_media_start(void* opaque, uint64_t song, AppleAuthCallback callback, void* user, void** output) {
    return start_media(opaque, song, callback, user, output, false);
}
extern "C" __attribute__((visibility("default")))
int cestbon_media_transfer(void* opaque, uint64_t song, AppleAuthCallback callback, void* user, void** output) {
    return start_media(opaque, song, callback, user, output, true);
}
extern "C" __attribute__((visibility("default")))
int cestbon_media_poll(void* opaque, AppleMediaInfo* info) {
    if (!opaque || !info) return -1;
    *info = {};
    auto& media = *static_cast<MediaSession*>(opaque);
    try {
        if (media.asset_request) {
            const int status = asset_poll(media.asset_request, &media.asset.value, &info->service_status);
            if (status == 0) return 0;
            asset_close(media.asset_request, false);
            media.asset_request = nullptr;
            if (status == 2 && !media.authentication_attempted) {
                media.authentication_attempted = true;
                MediaInteraction interaction(*media.account, media.callback, media.callback_user);
                if (!media_authenticate(media.account->playback_lease->storage)) return -7;
                info->service_status = 0;
                return media.start_asset();
            }
            if (status != 1) return status == 2 ? -7 : status;
            media_url(&media.url.value, media.asset.value.object);
            media_certificate_url(&media.certificate_url.value, media.asset.value.object);
            media_server_url(&media.server_url.value, media.asset.value.object);
            media_protocol(&media.protection_protocol.value, media.asset.value.object);
        }
        const auto* value = text(&media.url.value);
        const auto length = strlen(value);
        if (!length || length >= sizeof(info->url)) return -4;
        for (unsigned long i = 0; i <= length; ++i) info->url[i] = value[i];
        info->ready = 1;
        return 0;
    } catch (...) { return -5; }
}
extern "C" __attribute__((visibility("default")))
int cestbon_media_configure(void* opaque, const AppleMediaFormat* format, const char* content_id) {
    if (!opaque || !format || !content_id || !*content_id) return -1;
    auto& media = *static_cast<MediaSession*>(opaque);
    try {
        MediaInteraction interaction(*media.account,media.callback,media.callback_user);
        if (media.renderer) { renderer_close(media.renderer); media.renderer = nullptr; }
        if (!media.asset.value.object || media.asset_request) return -2;
        auto* controller = media_controller();
        const auto* certificate = playback_certificate(*media.account, controller, media.certificate_url.value);
        if (!certificate) return -10;
        char id[24]{};
        snprintf(id, sizeof(id), "%llu", static_cast<unsigned long long>(media.song));
        ScopedString song(id), uri(content_id), key_format("com.apple.streamingkeydelivery"), version("1");
        string_destroy(&media.license.value);
        media.license.value = {};
        if (media.license_response.value.owner) shared_pointer_release(media.license_response.value.owner);
        media.license_response.value = {};
        media_session(&media.license_response.value, controller, &song.value, &uri.value, &key_format.value,
            &version.value, &media.server_url.value, &media.protection_protocol.value, certificate);
        if (!media.license_response.value.object || !media_response_valid(media.license_response.value.object)) return -11;
        media_response_blob(&media.license.value, media.license_response.value.object);
        const char* license = text(&media.license.value);
        if (!*license) return -11;
        int status = renderer_create(format, &media.renderer);
        if (status) return -20000 + status;
        // 固定客户端的 fMP4 FairPlay 渲染类型。许可仅传入同一原生渲染器。
        status = renderer_protection(media.renderer, reinterpret_cast<const uint8_t*>(license),
            static_cast<uint32_t>(strlen(license)), 7);
        return status ? -30000 + status : 0;
    } catch (...) { return -12; }
}
extern "C" __attribute__((visibility("default")))
int cestbon_media_push(void* opaque, const AppleMediaSample* samples, uint32_t count, uint32_t end) {
    if (!opaque || count > 16 || (count && !samples)) return -1;
    auto& media = *static_cast<MediaSession*>(opaque);
    if (!media.renderer) return -2;
    for (uint32_t i = 0; i < count; ++i) {
        const auto& sample = samples[i];
        int result = renderer_push(media.renderer, sample.bytes, sample.length, sample.time_us,
            sample.duration_us, sample.protected_sample != 0);
        if (result) return result;
    }
    return end ? renderer_end(media.renderer) : 0;
}
extern "C" __attribute__((visibility("default")))
int cestbon_media_read(void* opaque, float* output, uint32_t capacity, AppleMediaPcm* report) {
    if (!opaque || !report) return -1;
    *report = {};
    auto& media = *static_cast<MediaSession*>(opaque);
    if (!media.renderer) return -2;
    return renderer_read(media.renderer, output, capacity, &report->samples, &report->ended, &report->time_us);
}
extern "C" __attribute__((visibility("default")))
int cestbon_media_close(void* opaque) {
    try { delete static_cast<MediaSession*>(opaque); return 0; }
    catch (...) { return -1; }
}

extern "C" __attribute__((visibility("default")))
int cestbon_lyrics_start(void* opaque, uint64_t song, void** output) {
    if (!opaque || active) return -1;
    const auto* account = static_cast<AccountSession*>(opaque);
    return lyrics_start(&account->context.value, song, output);
}
extern "C" __attribute__((visibility("default")))
int cestbon_lyrics_poll(void* request, char* text, uint32_t capacity, AppleLyricsReport* report) {
    return lyrics_poll(request, text, capacity, report);
}
extern "C" __attribute__((visibility("default")))
int cestbon_lyrics_close(void* request) { return lyrics_close(request); }

extern "C" __attribute__((visibility("default")))
int cestbon_library_access_start(void* opaque, const char* assertion, uint64_t accepted, void** output) {
    if (!opaque || active) return -1;
    const auto* account = static_cast<AccountSession*>(opaque);
    return library_access_start(&account->context.value, assertion, accepted, output);
}
extern "C" __attribute__((visibility("default")))
int cestbon_library_access_poll(void* request, char* output, uint32_t capacity,
    AppleLibraryAccessReport* report) {
    return library_access_poll(request, output, capacity, report);
}
extern "C" __attribute__((visibility("default")))
int cestbon_library_access_close(void* request) { return library_access_close(request); }

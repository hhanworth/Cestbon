#pragma once
#include <stdint.h>

// Caller-owned POD; the Android side retains no pointers after the call.
struct AppleAbiReport {
    uint32_t version;
    uint32_t process_id;
    uint32_t string_roundtrip;
    uint32_t http_header_roundtrip;
    uint32_t exception_contained;
};

enum AppleAccountProbeResult {
    APPLE_ACCOUNT_EMPTY = 0,
    APPLE_ACCOUNT_NOT_EMPTY,
    APPLE_ACCOUNT_EXCEPTION,
};

struct AppleRequestContextReport {
    int32_t init_error;
};

enum AppleRequestContextProbeResult {
    APPLE_REQUEST_CONTEXT_SIGNED_OUT = 0,
    APPLE_REQUEST_CONTEXT_INVALID_ARGUMENT,
    APPLE_REQUEST_CONTEXT_INIT_FAILED,
    APPLE_REQUEST_CONTEXT_HAS_ACCOUNT,
    APPLE_REQUEST_CONTEXT_EXCEPTION,
};

struct AppleAacReport {
    uint32_t sample_rate;
    uint32_t channels;
    uint32_t frames;
    int32_t decoder_status;
};

enum AppleAacProbeResult {
    APPLE_AAC_OK = 0,
    APPLE_AAC_NO_REPORT,
    APPLE_AAC_CREATE_FAILED,
    APPLE_AAC_UNEXPECTED_FORMAT,
    APPLE_AAC_DECODE_FAILED,
    APPLE_AAC_INVALID_PCM,
    APPLE_AAC_DISPOSE_FAILED,
    APPLE_AAC_EXCEPTION,
};

#ifdef __cplusplus
extern "C" {
#endif
int cestbon_apple_abi_probe(struct AppleAbiReport* report);

// Inspect a fresh in-memory account object. No session is created.
enum AppleAccountProbeResult cestbon_apple_abi_probe_account(void);

// Use a caller-owned empty scratch directory for the local account store and
// caches. The context and account objects are released before returning.
enum AppleRequestContextProbeResult cestbon_apple_abi_probe_request_context(
    const char* scratch, struct AppleRequestContextReport* report);

// Decode the shim's built-in tone. On failure, decoder_status retains the last
// Apple return code. The decoder and sample buffer stay on the Android side.
enum AppleAacProbeResult cestbon_apple_abi_probe_aac(struct AppleAacReport* report);
// 验证 Apple 同步渲染器对自有 AAC 样本输出非静音 PCM。
enum AppleAacProbeResult cestbon_apple_abi_probe_render_pcm(struct AppleAacReport* report);
#ifdef __cplusplus
}
#endif

// Account objects and callback strings are owned by the Android shim. A callback
// may block for user interaction; the host must retain its user data until the
// authenticate call returns. Returning nonzero cancels the requested interaction.
struct AppleAccountReport { int32_t status; uint32_t has_account; };
struct AppleAuthenticationReport {
    struct AppleAccountReport account;
    int32_t service_status;
    char customer_message[256];
};
struct AppleAuthChallenge {
    uint32_t kind; // 0: credentials, 1: second factor, 2: native dialog
    const char* title;
    const char* message;
    const char* const* choices;
    uint32_t choice_count;
};
struct AppleAuthAnswer {
    int32_t choice;
    char username[512];
    char password[2048];
};
typedef int (*AppleAuthCallback)(void*, const struct AppleAuthChallenge*, struct AppleAuthAnswer*);
#ifdef __cplusplus
extern "C" {
#endif
int cestbon_account_open(const char* directory, void** account, struct AppleAccountReport* report);
int cestbon_account_status(void* account, struct AppleAccountReport* report);
struct AppleAccountName { char given[256]; char family[256]; };
int cestbon_account_name(void* account, struct AppleAccountName* name);
// 1 when the native device identity is configured, 0 when absent, negative on error.
int cestbon_account_preflight(void);
// 在打开账号上下文前初始化当前进程的设备身份。
int cestbon_account_prepare_device(const char* identifier, int32_t* native_status);
int cestbon_account_authenticate_detailed(void* account, AppleAuthCallback callback, void* user,
    struct AppleAuthenticationReport* report);
int cestbon_account_close(void* account);
// 只报告当前授权上下文能否获得该曲目的原生媒体资产。
struct AppleAssetProbeReport {
    int32_t service_status;
    uint32_t has_asset;
    char protection_protocol[48];
};
int cestbon_account_probe_asset_protocol(void* account, uint64_t song, struct AppleAssetProbeReport* report);
#ifdef __cplusplus
}
#endif

// 当前曲目的租约和 Apple 渲染器由 Android shim 持有。
struct AppleMediaInfo { char url[8192]; int32_t service_status; uint32_t ready; };
struct AppleMediaFormat {
    uint32_t sample_rate;
    uint32_t channels;
    uint32_t codec; // AAC: 0x61616320; ALAC: 0x616c6163.
    uint32_t bits_per_sample;
    uint32_t frames_per_packet;
    const uint8_t* config;
    uint32_t config_length;
};
struct AppleMediaSample {
    const uint8_t* bytes;
    uint32_t length;
    uint64_t time_us;
    uint64_t duration_us;
    uint32_t protected_sample;
};
struct AppleMediaPcm { uint32_t samples; uint32_t ended; int32_t status; uint64_t time_us; };
#ifdef __cplusplus
extern "C" {
#endif
int cestbon_media_start(void* account, uint64_t song, AppleAuthCallback callback, void* user, void** media);
// 只在用户选择将当前播放切至此设备后调用一次。
int cestbon_media_transfer(void* account, uint64_t song, AppleAuthCallback callback, void* user, void** media);
int cestbon_media_poll(void* media, struct AppleMediaInfo* info);
int cestbon_media_configure(void* media, const struct AppleMediaFormat* format, const char* content_id);
int cestbon_media_push(void* media, const struct AppleMediaSample* samples, uint32_t count, uint32_t end);
int cestbon_media_read(void* media, float* output, uint32_t capacity, struct AppleMediaPcm* report);
int cestbon_media_close(void* media);
// 自有合成信号的逐样本 ALAC 验证；只返回格式和验证结果。
int cestbon_apple_abi_probe_alac(const struct AppleMediaFormat* format,
    const struct AppleMediaSample* packets, uint32_t count, struct AppleAacReport* report);
#ifdef __cplusplus
}
#endif

// 歌词网络请求异步运行，轮询接口只复制已完成的 TTML，最多 1 MiB。
struct AppleLyricsReport { uint32_t done; uint32_t length; int32_t status; };
#ifdef __cplusplus
extern "C" {
#endif
int cestbon_lyrics_start(void* account, uint64_t song, void** request);
int cestbon_lyrics_poll(void* request, char* text, uint32_t capacity, struct AppleLyricsReport* report);
int cestbon_lyrics_close(void* request);
#ifdef __cplusplus
}
#endif

// 原生授权会话签发资料库读取凭据，响应仅在内存中保存。
struct AppleLibraryAccessReport { uint32_t done; uint32_t length; int32_t status; };
#ifdef __cplusplus
extern "C" {
#endif
int cestbon_library_access_start(void* account, const char* assertion, uint64_t accepted_at_ms, void** request);
int cestbon_library_access_poll(void* request, char* bytes, uint32_t capacity, struct AppleLibraryAccessReport* report);
int cestbon_library_access_close(void* request);
#ifdef __cplusplus
}
#endif

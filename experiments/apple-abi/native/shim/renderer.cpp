#include "renderer.h"
#include "import.h"

namespace {
using imports::SharedPointer;
using imports::String;
struct Format { uint32_t codec, rate, channels, frames; };
struct alignas(8) Error { unsigned char storage[0x58]{}; };
extern "C" {
void decoder_construct(void*) asm("_ZN14SVAudioDecoderC2Ev");
void decoder_destroy(void*) asm("_ZN14SVAudioDecoderD2Ev");
void decoder_configure(Error*, void*, String*, Format, const SharedPointer*)
    asm("_ZN14SVAudioDecoder6configENSt6__ndk112basic_stringIcNS0_11char_traitsIcEENS0_9allocatorIcEEEE22AudioFormatDescriptionRKNS0_10shared_ptrI20SVAudioDecoderConfigEE");
int decoder_decode(void*, const void*, void*) asm("_ZN14SVAudioDecoder6decodeEPK13SVAudioSampleP8SVBuffer");
void audio_config_construct(void*, const uint8_t*, const uint32_t*, const uint32_t*, const uint32_t*)
    asm("_ZN20SVAudioDecoderConfigC2EPKhRKjS3_S3_");
void audio_config_destroy(void*) asm("_ZN20SVAudioDecoderConfigD2Ev");
void sample_construct(void*, const uint8_t*, const uint64_t*, const uint64_t*,
    const uint8_t*, const uint32_t*, const bool*)
    asm("_ZN13SVAudioSampleC2ERKhRKmS3_PS0_RKjRKb");
void buffer_construct(void*, const uint8_t*, const uint32_t*) asm("_ZN8SVBufferC2ERKhRKj");
void buffer_destroy(void*) asm("_ZN8SVBufferD2Ev");
void buffer_reset(void*) asm("_ZN8SVBuffer5resetEv");
void buffer_duration(void*, const uint64_t*) asm("_ZN8SVBuffer11setDurationERKm");
const uint8_t* buffer_data(const void*) asm("_ZNK8SVBuffer6bufferEv");
const uint64_t* buffer_time(const void*) asm("_ZNK8SVBuffer2tsEv");
bool error_failed(const Error*) asm("_ZNK7SVErrorcvbEv");
int error_component(const Error*) asm("_ZNK7SVError18componentErrorCodeEv");
uint8_t error_code(const Error*) asm("_ZNK7SVError9errorCodeEv");
void error_destroy(Error*) asm("_ZN7SVErrorD2Ev");
void native_protection(SharedPointer*, const uint32_t*, const uint8_t*, const uint32_t*,
    const uint8_t*, const uint32_t*, const uint32_t*, const bool*, const bool*)
    asm("_ZN18SVDecryptorFactory6createERKN11SVDecryptor15SVDecryptorTypeEPKhRKjS5_S7_RKNS0_20SVDecryptorTrackTypeERKbSC_");
void* memcpy(void*, const void*, unsigned long);
const void* current_exception_type() asm("__cxa_current_exception_type");
void* current_exception() asm("__cxa_current_primary_exception");
void release_exception(void*) asm("__cxa_decrement_exception_refcount");
extern const unsigned char native_error_type[] asm("_ZTI7SVError");
}
constexpr unsigned output_slots = 16;
constexpr unsigned output_samples = 8192;

struct Shared {
    SharedPointer value{};
    ~Shared() { if (value.owner) imports::shared_pointer_release(value.owner); }
    Shared() = default;
    Shared(const Shared&) = delete;
    Shared& operator=(const Shared&) = delete;
};
struct Configuration {
    alignas(8) unsigned char storage[0x20]{};
    Configuration(const uint8_t* asc, uint32_t size) {
        const uint32_t zero = 0;
        audio_config_construct(storage, asc, &size, &zero, &zero);
    }
    ~Configuration() { audio_config_destroy(storage); }
};
struct Decoder {
    alignas(8) unsigned char storage[0x78]{};
    Decoder() { decoder_construct(storage); }
    ~Decoder() { decoder_destroy(storage); }
};
struct PcmBuffer {
    alignas(8) unsigned char storage[0x58]{};
    explicit PcmBuffer(uint32_t capacity) {
        const uint8_t id = 0;
        buffer_construct(storage, &id, &capacity);
    }
    ~PcmBuffer() { buffer_destroy(storage); }
};
struct Sample {
    alignas(8) unsigned char storage[0x60]{};
    uint8_t* bytes;
    Sample(const uint8_t* data, uint32_t size, uint64_t time, uint64_t sequence,
        uint64_t duration) : bytes(new uint8_t[size + 4]{}) {
        memcpy(bytes, data, size);
        const uint8_t id = 0;
        const bool eos = false;
        try { sample_construct(storage, &id, &time, &sequence, bytes, &size, &eos); }
        catch (...) { delete[] bytes; throw; }
        buffer_duration(storage, &duration);
    }
    ~Sample() { buffer_destroy(storage); delete[] bytes; }
};
struct Block {
    float pcm[output_samples]{};
    uint32_t count = 0;
    uint64_t time = 0;
};
struct Renderer {
    Configuration config;
    Decoder decoder;
    PcmBuffer output;
    Shared protection;
    Block blocks[output_slots];
    uint32_t channels, sample_bytes, capacity_bytes;
    unsigned head = 0;
    unsigned count = 0;
    bool finishing = false;
    uint64_t sequence = 0;
    int failure = 0;
    explicit Renderer(const AppleMediaFormat& format)
        : config(format.config, format.config_length),
          output(format.frames_per_packet * format.channels * (format.bits_per_sample / 8)),
          channels(format.channels), sample_bytes(format.bits_per_sample / 8),
          capacity_bytes(format.frames_per_packet * format.channels * sample_bytes) {}
};
int status(const Error& error) {
    if (!error_failed(&error)) return 0;
    const int component = error_component(&error);
    return component < 0 ? component : -1000 - error_code(&error);
}
int caught(int fallback) {
    if (current_exception_type() != native_error_type) return fallback;
    auto* exception = static_cast<Error*>(current_exception());
    if (!exception) return fallback;
    const int result = status(*exception);
    release_exception(exception);
    return result ? result : fallback;
}
}

extern "C" int renderer_close(void* opaque) {
    try { delete static_cast<Renderer*>(opaque); return 0; }
    catch (...) { return caught(-30); }
}
extern "C" int renderer_create(const AppleMediaFormat* input, void** output) {
    if (!output || !input || !input->config || !input->config_length || input->config_length > 256 ||
        !input->sample_rate || input->sample_rate > 192000 || input->channels < 1 || input->channels > 2) return -1;
    const bool alac = input->codec == 0x616c6163;
    const auto be32 = [](const uint8_t* p) {
        return uint32_t(p[0]) << 24 | uint32_t(p[1]) << 16 | uint32_t(p[2]) << 8 | p[3];
    };
    if (alac) {
        if (input->config_length != 24 || (input->bits_per_sample != 16 && input->bits_per_sample != 24) ||
            !input->frames_per_packet || input->frames_per_packet > 4096 ||
            input->config[5] != input->bits_per_sample || input->config[9] != input->channels ||
            be32(input->config) != input->frames_per_packet || be32(input->config + 20) != input->sample_rate) return -1;
    } else if (input->codec != 0x61616320 || input->bits_per_sample != 16 || input->frames_per_packet != 1024) return -1;
    *output = nullptr;
    Renderer* renderer = nullptr;
    try {
        renderer = new Renderer(*input);
        const SharedPointer config{renderer->config.storage, nullptr};
        imports::ScopedString mime(alac ? "audio/alac" : "audio/mp4a-latm");
        const Format format{input->codec, input->sample_rate, input->channels, input->frames_per_packet};
        Error error;
        decoder_configure(&error, renderer->decoder.storage, &mime.value, format, &config);
        const int result = status(error);
        error_destroy(&error);
        if (result) { delete renderer; return result; }
        *output = renderer;
        return 0;
    } catch (...) { const int result = caught(-31); delete renderer; return result; }
}
extern "C" int renderer_protection(void* opaque, const uint8_t* response,
    uint32_t size, uint32_t type) {
    auto* renderer = static_cast<Renderer*>(opaque);
    if (!renderer || !response || !size || size > 65536 || renderer->finishing ||
        (type != 5 && type != 7)) return -1;
    try {
        Shared protection;
        const uint8_t empty = 0;
        const uint32_t zero = 0;
        const bool audio = true, offline = false;
        native_protection(&protection.value, &type, response, &size, &empty, &zero,
            &zero, &audio, &offline);
        if (!protection.value.object) return -5;
        const SharedPointer previous = renderer->protection.value;
        renderer->protection.value = protection.value;
        protection.value = previous;
        return 0;
    } catch (...) { return caught(-32); }
}
extern "C" int renderer_push(void* opaque, const uint8_t* bytes, uint32_t size,
    uint64_t time, uint64_t duration, bool encrypted) {
    auto* renderer = static_cast<Renderer*>(opaque);
    if (!renderer || !bytes || !size || size > 1024 * 1024 || renderer->finishing ||
        (encrypted && !renderer->protection.value.object)) return -1;
    if (renderer->failure) return renderer->failure;
    if (renderer->count == output_slots) return 1;
    try {
        Sample sample(bytes, size, time, renderer->sequence++, duration);
        if (encrypted) {
            // 固定库 _handleAudioMessage 在虚表 0x28 调用当前会话的样本处理，
            // 随即将同一 SVAudioSample 交给原生同步解码器。中间数据只在本次调用存活。
            auto* context = renderer->protection.value.object;
            auto** table = *static_cast<void***>(context);
            using ProcessSample = void (*)(void*, const void*);
            reinterpret_cast<ProcessSample>(table[5])(context, sample.storage);
        }
        buffer_reset(renderer->output.storage);
        const int decoded = decoder_decode(renderer->decoder.storage, sample.storage, renderer->output.storage);
        if (decoded < 0) { renderer->failure = decoded; return decoded; }
        if (decoded == 0) return 0;
        if (decoded > static_cast<int>(renderer->capacity_bytes) ||
            decoded % (renderer->channels * renderer->sample_bytes)) {
            renderer->failure = -4;
            return -4;
        }
        auto& block = renderer->blocks[(renderer->head + renderer->count) % output_slots];
        const auto* pcm = buffer_data(renderer->output.storage);
        if (!pcm) { renderer->failure = -4; return -4; }
        block.count = decoded / renderer->sample_bytes;
        block.time = *buffer_time(renderer->output.storage);
        for (uint32_t i = 0; i < block.count; ++i) {
            const auto* sample = pcm + i * renderer->sample_bytes;
            if (renderer->sample_bytes == 2) {
                const int16_t value = static_cast<int16_t>(uint16_t(sample[0]) | uint16_t(sample[1]) << 8);
                block.pcm[i] = static_cast<float>(value) / 32768.f;
            } else {
                const uint32_t bits = uint32_t(sample[0]) | uint32_t(sample[1]) << 8 | uint32_t(sample[2]) << 16;
                const int32_t value = static_cast<int32_t>(bits ^ 0x800000) - 0x800000;
                block.pcm[i] = static_cast<float>(value) / 8388608.f;
            }
        }
        ++renderer->count;
        return 0;
    } catch (...) { renderer->failure = caught(-33); return renderer->failure; }
}
extern "C" int renderer_end(void* opaque) {
    auto* renderer = static_cast<Renderer*>(opaque);
    if (!renderer) return -1;
    renderer->finishing = true;
    return renderer->failure;
}
extern "C" int renderer_read(void* opaque, float* pcm, uint32_t capacity,
    uint32_t* written, uint32_t* eos, uint64_t* time) {
    auto* renderer = static_cast<Renderer*>(opaque);
    if (!renderer || !pcm || !capacity || !written || !eos || !time) return -1;
    *written = 0; *eos = 0; *time = 0;
    if (renderer->failure) return renderer->failure;
    if (renderer->count) {
        auto& block = renderer->blocks[renderer->head];
        if (block.count > capacity) return -4;
        memcpy(pcm, block.pcm, block.count * sizeof(float));
        *written = block.count;
        *time = block.time;
        renderer->head = (renderer->head + 1) % output_slots;
        --renderer->count;
    }
    *eos = renderer->finishing && renderer->count == 0;
    return 0;
}

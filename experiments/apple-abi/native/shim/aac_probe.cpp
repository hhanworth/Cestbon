#include "api.h"
#include "renderer.h"

namespace {
struct AacDecoder;

// Fixed libandroidappmusic AAC ABI. The decoder remains opaque.
struct AacFormat {
    uint32_t codec;
    uint32_t sample_rate;
    uint32_t channels;
    uint32_t frames_per_packet;
};

extern "C" {
int32_t AACDecoder_CreateWithADTSPacket(const uint8_t* packet, uint32_t length, uint32_t output_format,
                                        AacDecoder** decoder, AacFormat* format);
int32_t AACDecoder_DecodePacket(AacDecoder* decoder, const void* packet_description,
                                const uint8_t* payload, uint32_t length, void* pcm, uint32_t* pcm_bytes);
int32_t AACDecoder_Dispose(AacDecoder** decoder);
}

struct Decoder {
    AacDecoder* handle = nullptr;
    ~Decoder() { if (handle) AACDecoder_Dispose(&handle); }
};

// Fourth ADTS frame of a self-generated 1 kHz tone. The trailing bytes pad the
// Android decoder's word reads and are excluded from the packet length.
constexpr uint32_t adts_header_bytes = 7;
constexpr uint32_t padding_bytes = 4;
alignas(4) constexpr uint8_t tone[] = {
    0xff, 0xf1, 0x4c, 0x40, 0x0a, 0x3f, 0xfc, 0x00, 0xfa, 0x32, 0x90, 0x83,
    0x3d, 0x30, 0x8c, 0x02, 0x21, 0x01, 0x08, 0x46, 0x66, 0x67, 0x2f, 0xfe,
    0xbf, 0xeb, 0xff, 0xfe, 0x3e, 0xb5, 0x77, 0x72, 0xf7, 0xd5, 0xc7, 0x7f,
    0xcf, 0xe2, 0x4f, 0xcf, 0xc7, 0xf7, 0xeb, 0xc0, 0x03, 0x03, 0x03, 0x0e,
    0xa5, 0x29, 0x4f, 0xe7, 0x2d, 0xa8, 0xae, 0xf7, 0x2e, 0xbb, 0xdd, 0x7d,
    0xe7, 0xba, 0xe5, 0x23, 0x73, 0xf9, 0xef, 0xde, 0xdf, 0xbc, 0xdf, 0xbf,
    0x7e, 0xf0, 0x01, 0x48, 0x80, 0x04, 0x02, 0xa0, 0xe0,
    0x00, 0x00, 0x00, 0x00,
};
}

extern "C" __attribute__((visibility("default")))
AppleAacProbeResult cestbon_apple_abi_probe_render_pcm(AppleAacReport* report) {
    if (!report) return APPLE_AAC_NO_REPORT;
    *report = {};
    void* handle = nullptr;
    const uint8_t asc[]{0x11, 0x88};
    const AppleMediaFormat format{48000, 1, 0x61616320, 16, 1024, asc, sizeof(asc)};
    int status = renderer_create(&format, &handle);
    if (status) { report->decoder_status = status; return APPLE_AAC_CREATE_FAILED; }
    constexpr unsigned packets = 20;
    auto push = [&](unsigned index) {
        return renderer_push(handle, tone + adts_header_bytes,
            sizeof(tone) - padding_bytes - adts_header_bytes,
            static_cast<uint64_t>(index) * 1024 * 1000000 / 48000,
            1024 * 1000000 / 48000, false);
    };
    unsigned sent = 0;
    for (; sent < 16 && !status; ++sent) status = push(sent);
    if (!status && push(sent) != 1) status = -6;
    unsigned frames = 0;
    bool positive = false, negative = false, finished = false;
    for (unsigned read = 0; !status && read <= packets && !finished; ++read) {
        if (sent < packets) {
            status = push(sent);
            if (status == 0) ++sent;
            else if (status != 1) break;
        } else if ((status = renderer_end(handle))) break;
        float pcm[4096]{};
        uint32_t written = 0, eos = 0;
        uint64_t time = 0;
        status = renderer_read(handle, pcm, 4096, &written, &eos, &time);
        if (status) break;
        const uint64_t expected_time = static_cast<uint64_t>(frames) * 1000000 / 48000;
        if (written != 1024 || time != expected_time) { status = -7; break; }
        for (unsigned i = 0; i < written; ++i) {
            positive |= pcm[i] > 512.f / 32768;
            negative |= pcm[i] < -512.f / 32768;
        }
        frames += written;
        finished = eos;
    }
    const int close = renderer_close(handle);
    report->decoder_status = status ? status : close;
    report->sample_rate = 48000;
    report->channels = 1;
    report->frames = frames;
    if (report->decoder_status) return APPLE_AAC_DECODE_FAILED;
    if (!finished || frames != packets * 1024 || !(positive && negative)) return APPLE_AAC_INVALID_PCM;
    return APPLE_AAC_OK;
}

extern "C" __attribute__((visibility("default"))) AppleAacProbeResult cestbon_apple_abi_probe_aac(AppleAacReport* report) {
    if (!report) return APPLE_AAC_NO_REPORT;
    *report = {};
    constexpr uint32_t packet_bytes = sizeof(tone) - padding_bytes;
    constexpr uint32_t pcm_s16 = 1;
    constexpr uint32_t frames_per_packet = 1024;
    try {
        Decoder decoder;
        AacFormat format{};
        report->decoder_status = AACDecoder_CreateWithADTSPacket(tone, packet_bytes, pcm_s16,
                                                                 &decoder.handle, &format);
        if (report->decoder_status != 0 || !decoder.handle) return APPLE_AAC_CREATE_FAILED;
        if (format.sample_rate != 48000 || format.channels != 1 || format.frames_per_packet != frames_per_packet) {
            return APPLE_AAC_UNEXPECTED_FORMAT;
        }

        int16_t pcm[frames_per_packet]{};
        uint32_t pcm_bytes = sizeof(pcm);
        report->decoder_status = AACDecoder_DecodePacket(decoder.handle, nullptr, tone + adts_header_bytes,
                                                         packet_bytes - adts_header_bytes, pcm, &pcm_bytes);
        if (report->decoder_status != 0) return APPLE_AAC_DECODE_FAILED;
        if (pcm_bytes != sizeof(pcm)) return APPLE_AAC_INVALID_PCM;

        bool positive = false;
        bool negative = false;
        for (const int16_t sample : pcm) {
            positive |= sample > 512;
            negative |= sample < -512;
        }
        if (!(positive && negative)) return APPLE_AAC_INVALID_PCM;

        report->decoder_status = AACDecoder_Dispose(&decoder.handle);
        if (report->decoder_status != 0) return APPLE_AAC_DISPOSE_FAILED;
        report->sample_rate = format.sample_rate;
        report->channels = format.channels;
        report->frames = pcm_bytes / sizeof(pcm[0]) / format.channels;
        return APPLE_AAC_OK;
    } catch (...) {
        return APPLE_AAC_EXCEPTION;
    }
}

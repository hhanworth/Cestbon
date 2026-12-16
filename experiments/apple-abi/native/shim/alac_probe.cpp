#include "renderer.h"

// 自有阶梯信号与本地 ALAC fixture 相同，逐样本验证原生解码和 float 边界。
extern "C" __attribute__((visibility("default")))
int cestbon_apple_abi_probe_alac(const AppleMediaFormat* format, const AppleMediaSample* packets,
    uint32_t count, AppleAacReport* report) {
    if (!format || !packets || !count || !report) return -1;
    *report = {};
    void* renderer = nullptr;
    int status = renderer_create(format, &renderer);
    if (status) { report->decoder_status = status; return status; }
    unsigned frame = 0;
    for (unsigned packet = 0; packet < count && !status; ++packet) {
        const auto& input = packets[packet];
        status = renderer_push(renderer, input.bytes, input.length, input.time_us, input.duration_us, false);
        float pcm[8192]{};
        uint32_t written = 0, ended = 0;
        uint64_t time = 0;
        if (!status) status = renderer_read(renderer, pcm, 8192, &written, &ended, &time);
        if (!status && (!written || time != input.time_us || ended)) status = -41;
        for (unsigned i = 0; i < written && !status; ++i) {
            const unsigned channel = i % format->channels;
            const uint32_t scale = 1U << (format->bits_per_sample - 1);
            const int32_t value = ((frame + i / format->channels) * 1733 + channel * 4400) % (scale * 2) - scale;
            const float expected = static_cast<float>(value) / static_cast<float>(scale);
            if (pcm[i] != expected) status = -42;
        }
        frame += written / format->channels;
    }
    if (!status) status = renderer_end(renderer);
    float remaining[8192]{};
    uint32_t written = 0, ended = 0;
    uint64_t time = 0;
    if (!status) status = renderer_read(renderer, remaining, 8192, &written, &ended, &time);
    if (!status && (written || !ended || frame != 8197)) status = -43;
    const int close = renderer_close(renderer);
    report->decoder_status = status ? status : close;
    report->sample_rate = format->sample_rate;
    report->channels = format->channels;
    report->frames = frame;
    return report->decoder_status;
}

#pragma once
#include "api.h"

// 仅在当前 Apple 原生会话内调用。返回 0 表示成功，1 表示输入已满，负数表示失败。
// 所有入口由宿主的原生所有者线程串行调用，输出采用标准化交错 float PCM，精确保留 16/24 位整数样本。
extern "C" {
int renderer_create(const AppleMediaFormat* format, void** output);
int renderer_protection(void* renderer, const uint8_t* opaque_response,
    uint32_t response_size, uint32_t type);
int renderer_push(void* renderer, const uint8_t* bytes, uint32_t size,
    uint64_t pts_us, uint64_t duration_us, bool encrypted);
// 暂无输出时仍返回 0，并将 written 设为 0。time_us 为本次缓冲首帧的媒体时刻。
int renderer_read(void* renderer, float* pcm, uint32_t capacity_samples,
    uint32_t* written, uint32_t* ended, uint64_t* time_us);
int renderer_end(void* renderer);
int renderer_close(void* renderer);
}

#pragma once
#include "api.h"
#include "import.h"

// 由账号所有者线程创建、读取和释放；HTTP 工作由 Apple 请求自行调度。
int lyrics_start(const imports::SharedPointer* context, uint64_t song, void** output);
int lyrics_poll(void* handle, char* output, uint32_t capacity, AppleLyricsReport* report);
int lyrics_close(void* handle);

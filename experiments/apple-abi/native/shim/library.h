#pragma once
#include "api.h"
#include "import.h"
int library_access_start(const imports::SharedPointer *context, const char *assertion,
                         uint64_t accepted_at_ms, void **request);
int library_access_poll(void *request, char *bytes, uint32_t capacity,
                        AppleLibraryAccessReport *report);
int library_access_close(void *request);

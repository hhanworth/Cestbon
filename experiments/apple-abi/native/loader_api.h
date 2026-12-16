#pragma once
#include <stddef.h>

// Call once, before any hybris_* function, from the runtime's owner thread.
// Paths are absolute; the fixed profile uses SDK 23. A nonzero result leaves
// a NUL-terminated diagnostic in error. Retain the DSO until process exit.
// `data_root` and `system_root` are the runtime's own Android directories. They
// are answered by the hooked getenv for Android libraries only; the host
// process environment is not modified.
#ifdef __cplusplus
extern "C" {
#endif
int cestbon_hybris_initialize(int sdk, const char* linker_path,
                              const char* library_path, const char* data_root,
                              const char* system_root, char* error, size_t capacity);
// Publish the runtime's Android directories in Bionic's own environ. Call
// after the Android libraries are loaded; the host environment is unchanged.
int cestbon_hybris_set_android_roots(const char* data_root,
                                     const char* system_root, char* error,
                                     size_t capacity);
#ifdef __cplusplus
}
#endif

#include <dlfcn.h>
#include <stdio.h>
#include <string.h>

static int initialized;
int cestbon_hybris_initialize(int sdk, const char *linker, const char *libraries,
                             const char *data_root, const char *system_root,
                             char *error, size_t capacity) {
    if (sdk != 23 || initialized++ || !libraries[0] || !data_root[0] || !system_root[0]) {
        snprintf(error, capacity, "invalid initialization");
        return -1;
    }
    if (!dlopen(linker, RTLD_NOW | RTLD_LOCAL)) {
        snprintf(error, capacity, "missing linker");
        return -1;
    }
    return 0;
}
void *hybris_dlopen(const char *path, int flags) { return dlopen(path, flags); }
void *hybris_dlsym(void *handle, const char *name) { return dlsym(handle, name); }
const char *hybris_dlerror(void) { return dlerror(); }

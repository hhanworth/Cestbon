#include "loader.h"
#include "loader_api.h"
#include <hybris/common/dlfcn.h>
#include <cstdlib>
#include <dlfcn.h>
#include <fstream>
#include <stdexcept>

namespace {
void check_elf(const std::filesystem::path& path) {
    unsigned char header[20]{};
    std::ifstream file(path, std::ios::binary);
    if (!file.read(reinterpret_cast<char*>(header), sizeof(header))) {
        throw std::runtime_error("library missing or unreadable: " + path.string());
    }
    if (header[0] != 0x7f || header[1] != 'E' || header[2] != 'L' || header[3] != 'F'
        || header[4] != 2 || header[5] != 1 || header[16] != 3 || header[17] != 0
        || header[18] != 62 || header[19] != 0) {
        throw std::runtime_error("expected x86_64 little-endian ELF DSO: " + path.string());
    }
}
std::string error() {
    const char* value = hybris_dlerror();
    return value ? value : "loader returned no diagnostic";
}
}
AndroidRuntime::AndroidRuntime(const std::filesystem::path& runtime,
                               const std::filesystem::path& executable)
    : libraries_(std::filesystem::canonical(runtime / "lib64")),
      shim_(executable.parent_path() / "android/libcestbon_apple_abi.so"),
      roots_(std::filesystem::temp_directory_path() / "cestbon-android-roots.XXXXXX") {
    // mkdtemp rewrites the template in place; keep the created name.
    std::string created = roots_.string();
    if (!mkdtemp(created.data())) {
        throw std::runtime_error("create Android runtime root directory");
    }
    roots_ = created;
    data_root_ = roots_ / "data";
    system_root_ = roots_ / "system";
    std::filesystem::create_directories(data_root_ / "misc/zoneinfo");
    std::filesystem::create_directories(system_root_ / "usr/share/zoneinfo");
    const auto linker = executable.parent_path() / "hybris/linker/mm.so";
    char diagnostic[1024]{};
    if (cestbon_hybris_initialize(23, linker.c_str(), libraries_.c_str(),
                                 data_root_.c_str(), system_root_.c_str(),
                                 diagnostic, sizeof(diagnostic)) != 0) {
        throw std::runtime_error(std::string("initialize: ") + diagnostic);
    }
}
AndroidRuntime::~AndroidRuntime() {
    // The probe owns its Android directories; nothing outside them is touched.
    std::error_code ignored;
    std::filesystem::remove_all(roots_, ignored);
}
void AndroidRuntime::publish_android_roots() {
    char diagnostic[1024]{};
    if (cestbon_hybris_set_android_roots(data_root_.c_str(), system_root_.c_str(),
                                         diagnostic, sizeof(diagnostic)) != 0) {
        throw std::runtime_error(std::string("android roots: ") + diagnostic);
    }
}
void* AndroidRuntime::load(const std::string& name) {
    const auto path = libraries_ / name;
    check_elf(path);
    void* handle = hybris_dlopen(path.c_str(), RTLD_NOW | RTLD_GLOBAL);
    if (!handle) {
        throw std::runtime_error("load " + name + ": " + error());
    }
    return handle;
}
void* AndroidRuntime::symbol(void* handle, const char* name) {
    hybris_dlerror();
    void* value = hybris_dlsym(handle, name);
    if (!value) {
        throw std::runtime_error(std::string("resolve ") + name + ": " + error());
    }
    return value;
}
void* AndroidRuntime::load_shim() {
    check_elf(shim_);
    void* handle = hybris_dlopen(shim_.c_str(), RTLD_NOW | RTLD_LOCAL);
    if (!handle) {
        throw std::runtime_error("load Android ABI shim: " + error());
    }
    return handle;
}

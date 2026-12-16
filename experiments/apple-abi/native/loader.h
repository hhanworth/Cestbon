#pragma once
#include <filesystem>
#include <string>

// libhybris and Android DSOs have process lifetime; individual C++ objects are
// released in their Android runtime. Do not unload DSOs beneath TLS/callbacks.
class AndroidRuntime {
public:
    AndroidRuntime(const std::filesystem::path& runtime, const std::filesystem::path& executable);
    ~AndroidRuntime();
    void* load(const std::string& name);
    void publish_android_roots();
    static void* symbol(void* handle, const char* name);
    void* load_shim();
private:
    std::filesystem::path libraries_;
    std::filesystem::path shim_;
    std::filesystem::path roots_;
    // The runtime's own Android directories, answered by the hooked getenv.
    std::filesystem::path data_root_;
    std::filesystem::path system_root_;
};

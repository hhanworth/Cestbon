#include "loader.h"
#include "shim/api.h"
#include <cerrno>
#include <cstdlib>
#include <iostream>
#include <stdexcept>
#include <string_view>
#include <system_error>
#include <unistd.h>

namespace {
const char* aac_failure(AppleAacProbeResult result) {
    switch (result) {
        case APPLE_AAC_CREATE_FAILED: return "create decoder";
        case APPLE_AAC_UNEXPECTED_FORMAT: return "unexpected format";
        case APPLE_AAC_DECODE_FAILED: return "decode packet";
        case APPLE_AAC_INVALID_PCM: return "invalid PCM";
        case APPLE_AAC_DISPOSE_FAILED: return "dispose decoder";
        case APPLE_AAC_EXCEPTION: return "Android C++ exception";
        default: return "invalid probe result";
    }
}

void check_account(void* shim) {
    const auto account_probe = reinterpret_cast<decltype(&cestbon_apple_abi_probe_account)>(
        AndroidRuntime::symbol(shim, "cestbon_apple_abi_probe_account"));
    const auto account_result = account_probe();
    if (account_result != APPLE_ACCOUNT_EMPTY) {
        throw std::runtime_error(account_result == APPLE_ACCOUNT_NOT_EMPTY
            ? "Apple account object: expected a fresh empty account"
            : "Apple account object: Android C++ exception");
    }
    std::cout << "account_object=empty" << std::endl;

    const auto context_probe = reinterpret_cast<decltype(&cestbon_apple_abi_probe_request_context)>(
        AndroidRuntime::symbol(shim, "cestbon_apple_abi_probe_request_context"));
    auto scratch = (std::filesystem::temp_directory_path() / "cestbon-apple-context.XXXXXX").string();
    if (!mkdtemp(scratch.data())) {
        throw std::system_error(errno, std::generic_category(), "create account context scratch directory");
    }
    AppleRequestContextReport report{};
    const auto result = context_probe(scratch.c_str(), &report);
    std::filesystem::remove_all(scratch);
    switch (result) {
        case APPLE_REQUEST_CONTEXT_SIGNED_OUT: break;
        case APPLE_REQUEST_CONTEXT_INIT_FAILED:
            throw std::runtime_error("initialize Apple request context: status " + std::to_string(report.init_error));
        case APPLE_REQUEST_CONTEXT_HAS_ACCOUNT:
            throw std::runtime_error("Apple request context: expected an empty account store");
        case APPLE_REQUEST_CONTEXT_EXCEPTION:
            throw std::runtime_error("Apple request context: Android C++ exception");
        default:
            throw std::runtime_error("Apple request context: invalid probe result");
    }
    std::cout << "request_context=signed_out" << std::endl;
}

void check_aac(void* shim) {
    const auto aac_probe = reinterpret_cast<decltype(&cestbon_apple_abi_probe_aac)>(
        AndroidRuntime::symbol(shim, "cestbon_apple_abi_probe_aac"));
    AppleAacReport aac{};
    const auto aac_result = aac_probe(&aac);
    if (aac_result != APPLE_AAC_OK) {
        throw std::runtime_error(std::string("Apple AAC fixture: ") + aac_failure(aac_result)
                                 + " (decoder status " + std::to_string(aac.decoder_status) + ")");
    }
    std::cout << "aac_sample_rate=" << aac.sample_rate << " aac_channels=" << aac.channels
              << " aac_pcm_frames=" << aac.frames << std::endl;
    const auto render_probe = reinterpret_cast<decltype(&cestbon_apple_abi_probe_render_pcm)>(
        AndroidRuntime::symbol(shim, "cestbon_apple_abi_probe_render_pcm"));
    AppleAacReport pcm{};
    const auto render_result = render_probe(&pcm);
    if (render_result != APPLE_AAC_OK) {
        throw std::runtime_error(std::string("Apple 原生 PCM 验证失败：") + aac_failure(render_result));
    }
    std::cout << "render_pcm_rate=" << pcm.sample_rate << " render_pcm_channels=" << pcm.channels
              << " render_pcm_frames=" << pcm.frames << std::endl;
}
void run(AndroidRuntime& android, bool call) {
    std::cout << "host=linux-x86_64 backend=libhybris process=" << getpid() << std::endl;
    const auto load = [&](const char* library) {
        auto* handle = android.load(library);
        std::cout << "loaded=" << library << std::endl;
        return handle;
    };
    load("libc++_shared.so");
    // Bionic's libc.so is mapped by now; publish this runtime's Android roots
    // before any Apple library reads its own environment.
    android.publish_android_roots();
    load("libmediaplatform.so");
    auto* stores = load("libstoreservicescore.so");
    android.symbol(stores, "_ZN17storeservicescore16AuthenticateFlow3runEv");
    android.symbol(stores, "_ZNK17storeservicescore18CredentialsRequest28requiresHSA2VerificationCodeEv");
    std::cout << "account_symbols=resolved" << std::endl;
    load("libCoreFP.so");
    load("libCoreLSKD.so");
    load("libCoreADI.so");
    auto* app = load("libandroidappmusic.so");
    android.symbol(app, "JNI_OnLoad");
    std::cout << "android_jni_on_load=resolved" << std::endl;
    if (call) {
        auto* shim = android.load_shim();
        auto probe = reinterpret_cast<decltype(&cestbon_apple_abi_probe)>(android.symbol(shim, "cestbon_apple_abi_probe"));
        AppleAbiReport report{};
        const int result = probe(&report);
        if (result != 0 || report.version != 1) throw std::runtime_error("Apple C++ ABI call failed: " + std::to_string(result));
        if (report.process_id != static_cast<uint32_t>(getpid())) {
            throw std::runtime_error("Android ABI report did not originate in this process");
        }
        std::cout << "same_pid=1 android_string=" << report.string_roundtrip
                  << " apple_http_header=" << report.http_header_roundtrip
                  << " android_exception=" << report.exception_contained << std::endl;
        check_account(shim);
        check_aac(shim);
    }
    std::cout << "load=ready account=unavailable playback=unavailable" << std::endl;
}

}

int main(int argc, char** argv) {
    try {
        std::filesystem::path runtime;
        bool call = false;
        for (int i = 1; i < argc; ++i) {
            const std::string_view arg(argv[i]);
            if (arg == "--help") {
                std::cout << "wrapper-lite-native --runtime DIR [--call]\n"
                             "Loads Apple Android DSOs in this Linux process.\n"
                             "--call checks local ABI calls, a signed-out request context, and an AAC fixture.\n";
                return 0;
            }
            if (arg == "--runtime" && i + 1 < argc) runtime = argv[++i];
            else if (arg == "--call") call = true;
            else throw std::runtime_error("usage: wrapper-lite-native --runtime DIR [--call]");
        }
        if (runtime.empty()) throw std::runtime_error("--runtime is required");
        const auto executable = std::filesystem::canonical("/proc/self/exe");
        // Own the runtime in this scope so its Android directories are removed
        // before the process reports success.
        AndroidRuntime android(runtime, executable);
        run(android, call);
        return 0;
    } catch (const std::exception& error) {
        std::cerr << "wrapper-lite-native: " << error.what() << '\n';
        return 1;
    }
}

#include "api.h"
#include "import.h"

namespace {
struct Account {
    imports::Account value;
    Account() { imports::account_construct(&value); }
    ~Account() { imports::account_destroy(&value); }
    Account(const Account&) = delete;
    Account& operator=(const Account&) = delete;
};

struct ContextConfig {
    imports::RequestContextConfig value{};
    ContextConfig() { imports::config_construct(&value); }
    ~ContextConfig() { imports::config_destroy(&value); }
    ContextConfig(const ContextConfig&) = delete;
    ContextConfig& operator=(const ContextConfig&) = delete;
};

struct SharedOwner {
    imports::SharedPointer value{};
    SharedOwner() = default;
    ~SharedOwner() { if (value.owner) imports::shared_pointer_release(value.owner); }
    SharedOwner(const SharedOwner&) = delete;
    SharedOwner& operator=(const SharedOwner&) = delete;
};

struct InitResult {
    imports::StoreError value;
    InitResult(imports::RequestContext* context, const imports::SharedPointer& config) {
        imports::init_request_context(&value, context, &config);
    }
    ~InitResult() { imports::store_error_destroy(&value); }
    InitResult(const InitResult&) = delete;
    InitResult& operator=(const InitResult&) = delete;
};
}

extern "C" __attribute__((visibility("default"))) AppleAccountProbeResult cestbon_apple_abi_probe_account() {
    try {
        Account account;
        const auto* identifier = imports::account_identifier(&account.value);
        if (imports::account_dsid(&account.value) == 0 && imports::string_compare(identifier, "") == 0) {
            return APPLE_ACCOUNT_EMPTY;
        }
        return APPLE_ACCOUNT_NOT_EMPTY;
    } catch (...) {
        return APPLE_ACCOUNT_EXCEPTION;
    }
}

extern "C" __attribute__((visibility("default"))) AppleRequestContextProbeResult
cestbon_apple_abi_probe_request_context(const char* scratch, AppleRequestContextReport* report) {
    if (!scratch || !*scratch || !report) return APPLE_REQUEST_CONTEXT_INVALID_ARGUMENT;
    *report = {};
    try {
        imports::ScopedString path(scratch);
        ContextConfig config;
        imports::config_set_base_directory(&config.value, &path.value);
        // Empty shared_ptr owner with a borrowed object. Config outlives context.
        const imports::SharedPointer borrowed_config{&config.value, nullptr};
        SharedOwner context;
        imports::make_request_context(&context.value, &path.value);
        auto* request_context = static_cast<imports::RequestContext*>(context.value.object);
        InitResult init(request_context, borrowed_config);
        report->init_error = *imports::store_error_code(&init.value);
        if (report->init_error != 0) return APPLE_REQUEST_CONTEXT_INIT_FAILED;
        SharedOwner account;
        imports::request_context_account(&account.value, request_context);
        return account.value.object ? APPLE_REQUEST_CONTEXT_HAS_ACCOUNT : APPLE_REQUEST_CONTEXT_SIGNED_OUT;
    } catch (...) {
        return APPLE_REQUEST_CONTEXT_EXCEPTION;
    }
}

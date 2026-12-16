#pragma once

// x86_64 Android ABI of the fixed wrapper-lite library set. No host STL object
// crosses the shim.
namespace imports {
struct alignas(8) String { unsigned char storage[24]; };
// HTTPMessage::responseWithStatus allocates a 0xa0-byte shared block and
// constructs the message at offset 0x18 in this revision of libmediaplatform.
struct alignas(8) HttpMessage { unsigned char storage[0xa0 - 0x18]; };
// The library allocates a 0xd8-byte shared block with Account at offset 0x18.
struct alignas(8) Account { unsigned char storage[0xd8 - 0x18]; };
struct RequestContext;
// The package's config factory constructs 0x1c0 bytes at block offset 0x20.
struct alignas(8) RequestContextConfig { unsigned char storage[0x1c0]; };
struct alignas(8) StoreError { unsigned char storage[0x58]; };
struct SharedPointer {
    void* object;
    void* owner;
};

extern "C" {
void string_construct(String*, const char*)
    asm("_ZNSt6__ndk112basic_stringIcNS_11char_traitsIcEENS_9allocatorIcEEEC2IDnEEPKc");
int string_compare(const String*, const char*)
    asm("_ZNKSt6__ndk112basic_stringIcNS_11char_traitsIcEENS_9allocatorIcEEE7compareEPKc");
void string_destroy(String*)
    asm("_ZNSt6__ndk112basic_stringIcNS_11char_traitsIcEENS_9allocatorIcEEED1Ev");
void message_construct(HttpMessage*) asm("_ZN13mediaplatform11HTTPMessageC2Ev");
void message_destroy(HttpMessage*) asm("_ZN13mediaplatform11HTTPMessageD2Ev");
void set_header(HttpMessage*, const String*, const String*)
    asm("_ZN13mediaplatform11HTTPMessage9setHeaderERKNSt6__ndk112basic_stringIcNS1_11char_traitsIcEENS1_9allocatorIcEEEES9_");
bool has_header(const HttpMessage*, const String*, const String*)
    asm("_ZNK13mediaplatform11HTTPMessage13hasHTTPHeaderERKNSt6__ndk112basic_stringIcNS1_11char_traitsIcEENS1_9allocatorIcEEEES9_");
void account_construct(Account*) asm("_ZN17storeservicescore7AccountC2Ev");
void account_destroy(Account*) asm("_ZN17storeservicescore7AccountD2Ev");
long account_dsid(const Account*) asm("_ZNK17storeservicescore7Account4DSIDEv");
const String* account_first_name(const Account*) asm("_ZNK17storeservicescore7Account9firstNameEv");
const String* account_last_name(const Account*) asm("_ZNK17storeservicescore7Account8lastNameEv");
const String* account_identifier(const Account*)
    asm("_ZNK17storeservicescore7Account17accountIdentifierEv");
void config_construct(RequestContextConfig*) asm("_ZN17storeservicescore20RequestContextConfigC2Ev");
void config_destroy(RequestContextConfig*) asm("_ZN17storeservicescore20RequestContextConfigD2Ev");
void config_set_base_directory(RequestContextConfig*, const String*)
    asm("_ZN17storeservicescore20RequestContextConfig20setBaseDirectoryPathERKNSt6__ndk112basic_stringIcNS1_11char_traitsIcEENS1_9allocatorIcEEEE");
// Nontrivial return values use hidden caller-provided storage on x86_64.
void make_request_context(SharedPointer*, String*)
    asm("_ZNSt6__ndk110shared_ptrIN17storeservicescore14RequestContextEE11make_sharedIJRNS_12basic_stringIcNS_11char_traitsIcEENS_9allocatorIcEEEEEEES3_DpOT_");
void init_request_context(StoreError*, RequestContext*, const SharedPointer*)
    asm("_ZN17storeservicescore14RequestContext4initERKNSt6__ndk110shared_ptrINS_20RequestContextConfigEEE");
void request_context_account(SharedPointer*, const RequestContext*)
    asm("_ZNK17storeservicescore14RequestContext7accountEv");
const int* store_error_code(const StoreError*)
    asm("_ZNK17storeservicescore19StoreErrorCondition9errorCodeEv");
void store_error_destroy(StoreError*) asm("_ZN17storeservicescore19StoreErrorConditionD2Ev");
void shared_pointer_release(void*) asm("_ZNSt6__ndk119__shared_weak_count16__release_sharedEv");
}

struct ScopedString {
    String value;
    explicit ScopedString(const char* text) { string_construct(&value, text); }
    ~ScopedString() { string_destroy(&value); }
    ScopedString(const ScopedString&) = delete;
    ScopedString& operator=(const ScopedString&) = delete;
};
}

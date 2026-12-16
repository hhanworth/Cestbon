#pragma once
#include "import.h"

// Fixed bf6543e library set. Playback leases, playback assets and the FairPlay
// session controller are declared here for the in-session media path only. No
// key material, persistent key or decryptor object leaves the Android shim.
namespace imports {
// libc++ std::function holds three words on x86_64.
struct alignas(8) Function { void* storage[3]; };
// libc++ vector<T> returned by value.
struct VectorOfShared { SharedPointer *begin, *end, *capacity; };

extern "C" {
// SVFootHillSessionCtrl
void* foothill_instance() asm("_ZN21SVFootHillSessionCtrl8instanceEv");
void foothill_destroy() asm("_ZN21SVFootHillSessionCtrl7destroyEv");
void foothill_reset_all_contexts(void*) asm("_ZN21SVFootHillSessionCtrl16resetAllContextsEv");
// Returns a shared_ptr<SVFootHillPKey> in caller-provided storage.
void foothill_persistent_key(SharedPointer*, void*, const String*, const String*, const String*,
                             const String*, const String*, const String*, const String*, const String*)
    asm("_ZN21SVFootHillSessionCtrl16getPersistentKeyERKNSt6__ndk112basic_stringIcNS0_11char_traitsIcEENS0_9allocatorIcEEEES8_S8_S8_S8_S8_S8_S8_");
// Returns a shared_ptr<SVFootHillPContext> in caller-provided storage.
void foothill_decrypt_context(SharedPointer*, void*, const String*, const int*, const bool*)
    asm("_ZN21SVFootHillSessionCtrl14decryptContextERKNSt6__ndk112basic_stringIcNS0_11char_traitsIcEENS0_9allocatorIcEEEERKN11SVDecryptor15SVDecryptorTypeERKb");
void foothill_clean_keys(void*, const String*)
    asm("_ZN21SVFootHillSessionCtrl9cleanKeysERKNSt6__ndk112basic_stringIcNS0_11char_traitsIcEENS0_9allocatorIcEEE");
// SVFootHillPKey / SVFootHillPContext accessors. `ckc` is a std::string.
const String* pkey_ckc(void*) asm("_ZNK14SVFootHillPKey3ckcEv");
bool pkey_has_valid_key(void*) asm("_ZNK14SVFootHillPKey11hasValidKeyEv");
long pkey_status(void*) asm("_ZNK14SVFootHillPKey6statusEv");
void pkey_release(SharedPointer*) asm("_ZNSt6__ndk110shared_ptrI14SVFootHillPKeyED2Ev");
void pcontext_release(SharedPointer*) asm("_ZNSt6__ndk110shared_ptrI18SVFootHillPContextED2Ev");

// SVPlaybackLeaseManager. The constructor takes two std::function objects by
// const reference; `end_lease` and `error` callbacks are owned by the manager.
void lease_manager_construct(void*, const Function*, const Function*)
    asm("_ZN22SVPlaybackLeaseManagerC2ERKNSt6__ndk18functionIFvRKiEEERKNS1_IFvRKNS0_10shared_ptrIN17storeservicescore19StoreErrorConditionEEEEEE");
void lease_manager_destroy(void*) asm("_ZN22SVPlaybackLeaseManagerD1Ev");
void lease_manager_request_lease(void*, const bool*) asm("_ZN22SVPlaybackLeaseManager12requestLeaseERKb");
void lease_manager_end_lease(void*) asm("_ZN22SVPlaybackLeaseManager8endLeaseEv");
void lease_manager_release(void*) asm("_ZN22SVPlaybackLeaseManager7releaseEv");
void lease_manager_refresh_automatically(void*, const bool*)
    asm("_ZN22SVPlaybackLeaseManager25refreshLeaseAutomaticallyERKb");
void lease_manager_cancel_pending(void*) asm("_ZN22SVPlaybackLeaseManager26cancelPendingAssetRequestsEv");
// Returns a shared_ptr<SVPlaybackAssetResponse> in caller-provided storage.
void lease_manager_request_asset(SharedPointer*, void*, const unsigned long*, const VectorOfShared*,
                                 const bool*)
    asm("_ZN22SVPlaybackLeaseManager12requestAssetERKmRKNSt6__ndk16vectorINS2_12basic_stringIcNS2_11char_traitsIcEENS2_9allocatorIcEEEENS7_IS9_EEEERKb");

// SVPlaybackAssetResponse
bool asset_response_has_valid_asset(void*) asm("_ZNK23SVPlaybackAssetResponse13hasValidAssetEv");
int asset_response_error_code(void*) asm("_ZNK23SVPlaybackAssetResponse9errorCodeEv");
const String* asset_response_error_message(void*) asm("_ZNK23SVPlaybackAssetResponse12errorMessageEv");
const String* asset_response_key_cert_url(void*) asm("_ZNK23SVPlaybackAssetResponse10keyCertUrlEv");
const String* asset_response_key_server_url(void*) asm("_ZNK23SVPlaybackAssetResponse12keyServerUrlEv");
const String* asset_response_key_server_protocol(void*)
    asm("_ZNK23SVPlaybackAssetResponse21keyServerProtocolTypeEv");
// Returns a shared_ptr<PlaybackAsset> in caller-provided storage.
void asset_response_playback_asset(SharedPointer*, void*)
    asm("_ZNK23SVPlaybackAssetResponse13playbackAssetEv");
void asset_response_release(SharedPointer*)
    asm("_ZNSt6__ndk110shared_ptrI23SVPlaybackAssetResponseED2Ev");

// storeservicescore::PlaybackAsset
const String* playback_asset_url(void*) asm("_ZNK17storeservicescore13PlaybackAsset9URLStringEv");
const String* playback_asset_flavor(void*) asm("_ZNK17storeservicescore13PlaybackAsset6flavorEv");
void playback_asset_release(SharedPointer*)
    asm("_ZNSt6__ndk110shared_ptrIN17storeservicescore13PlaybackAssetEED2Ev");

// SVDecryptorFactory::create returns a shared_ptr<SVDecryptor>. Sample buffers
// stay on the Android side; only decrypted sample bytes are handed back.
void decryptor_create(SharedPointer*, const int*, const unsigned char*, const unsigned int*,
                      const unsigned char*, const unsigned int*, const int*, const bool*, const bool*)
    asm("_ZN18SVDecryptorFactory6createERKN11SVDecryptor15SVDecryptorTypeEPKhRKjS5_S7_RKNS0_20SVDecryptorTrackTypeERKbSC_");
void decryptor_release(SharedPointer*) asm("_ZNSt6__ndk110shared_ptrI11SVDecryptorED2Ev");
}

// std::function layout used by SVPlaybackLeaseManager's constructor: a pointer
// to a vtable-like manager record plus two words of storage. libc++ calls
// `manager->invoker(function)` and reads `manager->destroy` on teardown.
struct FunctionManager {
    void (*invoker)(const void*, const void*);
    void (*destroy)(void*);
};
}

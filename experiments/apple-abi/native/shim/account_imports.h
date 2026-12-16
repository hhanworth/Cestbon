#pragma once
#include "import.h"

// Fixed bf6543e library set; these names were verified against its exports.
namespace imports {
struct Vector { SharedPointer *begin, *end, *capacity; };
extern "C" {
void device_instance(SharedPointer*) asm("_ZN17storeservicescore10DeviceGUID8instanceEv");
bool device_configured(void*) asm("_ZN17storeservicescore10DeviceGUID12isConfiguredEv");
int foothill_configure(const String*)
    asm("_ZN14FootHillConfig6configERKNSt6__ndk112basic_stringIcNS0_11char_traitsIcEENS0_9allocatorIcEEEE");
void device_configure(StoreError*, void*, const String*, const String*, const unsigned int*, const bool*)
    asm("_ZN17storeservicescore10DeviceGUID9configureERKNSt6__ndk112basic_stringIcNS1_11char_traitsIcEENS1_9allocatorIcEEEES9_RKjRKb");
void make_presentation(SharedPointer*) asm("_ZNSt6__ndk110shared_ptrIN20androidstoreservices28AndroidPresentationInterfaceEE11make_sharedIJEEES3_DpOT_");
void presentation_credentials(void*, void (*)(SharedPointer*, SharedPointer*)) asm("_ZN20androidstoreservices28AndroidPresentationInterface21setCredentialsHandlerEPFvNSt6__ndk110shared_ptrIN17storeservicescore18CredentialsRequestEEENS2_INS_33AndroidCredentialsResponseHandlerEEEE");
void presentation_dialog(void*, void (*)(long, SharedPointer*, SharedPointer*)) asm("_ZN20androidstoreservices28AndroidPresentationInterface16setDialogHandlerEPFvlNSt6__ndk110shared_ptrIN17storeservicescore14ProtocolDialogEEENS2_INS_36AndroidProtocolDialogResponseHandlerEEEE");
void context_presentation(RequestContext*, const SharedPointer*) asm("_ZN17storeservicescore14RequestContext24setPresentationInterfaceERKNSt6__ndk110shared_ptrINS_21PresentationInterfaceEEE");
void context_fairplay_directory(RequestContext*, const String*)
    asm("_ZN17storeservicescore14RequestContext24setFairPlayDirectoryPathERKNSt6__ndk112basic_stringIcNS1_11char_traitsIcEENS1_9allocatorIcEEEE");
void make_authentication(SharedPointer*, SharedPointer*) asm("_ZNSt6__ndk110shared_ptrIN17storeservicescore16AuthenticateFlowEE11make_sharedIJRNS0_INS1_14RequestContextEEEEEES3_DpOT_");
void authenticate(void*) asm("_ZN17storeservicescore16AuthenticateFlow3runEv");
SharedPointer* auth_response(void*) asm("_ZNK17storeservicescore16AuthenticateFlow8responseEv");
int auth_response_type(void*) asm("_ZNK17storeservicescore20AuthenticateResponse12responseTypeEv");
SharedPointer* auth_error(void*) asm("_ZNK17storeservicescore20AuthenticateResponse5errorEv");
const String* auth_customer_message(void*) asm("_ZNK17storeservicescore20AuthenticateResponse15customerMessageEv");
const int* external_error_code(const StoreError*)
    asm("_ZNK17storeservicescore19StoreErrorCondition17externalErrorCodeEv");
const String* credential_title(void*) asm("_ZNK17storeservicescore18CredentialsRequest5titleEv");
const String* credential_message(void*) asm("_ZNK17storeservicescore18CredentialsRequest7messageEv");
bool credential_second_factor(void*) asm("_ZNK17storeservicescore18CredentialsRequest28requiresHSA2VerificationCodeEv");
void credentials_construct(void*) asm("_ZN17storeservicescore19CredentialsResponseC1Ev");
void credentials_user(void*, const String*) asm("_ZN17storeservicescore19CredentialsResponse11setUserNameERKNSt6__ndk112basic_stringIcNS1_11char_traitsIcEENS1_9allocatorIcEEEE");
void credentials_password(void*, const String*) asm("_ZN17storeservicescore19CredentialsResponse11setPasswordERKNSt6__ndk112basic_stringIcNS1_11char_traitsIcEENS1_9allocatorIcEEEE");
void credentials_type(void*, int) asm("_ZN17storeservicescore19CredentialsResponse15setResponseTypeENS0_12ResponseTypeE");
void respond_credentials(void*, const SharedPointer*) asm("_ZN20androidstoreservices28AndroidPresentationInterface25handleCredentialsResponseERKNSt6__ndk110shared_ptrIN17storeservicescore19CredentialsResponseEEE");
const String* dialog_title(void*) asm("_ZNK17storeservicescore14ProtocolDialog5titleEv");
const String* dialog_message(void*) asm("_ZNK17storeservicescore14ProtocolDialog7messageEv");
const Vector* dialog_buttons(void*) asm("_ZNK17storeservicescore14ProtocolDialog7buttonsEv");
const String* button_title(void*) asm("_ZNK17storeservicescore14ProtocolButton5titleEv");
void dialog_construct(void*) asm("_ZN17storeservicescore22ProtocolDialogResponseC1Ev");
void dialog_select(void*, const SharedPointer*) asm("_ZN17storeservicescore22ProtocolDialogResponse17setSelectedButtonERKNSt6__ndk110shared_ptrINS_14ProtocolButtonEEE");
void respond_dialog(void*, const long*, const SharedPointer*) asm("_ZN20androidstoreservices28AndroidPresentationInterface28handleProtocolDialogResponseERKlRKNSt6__ndk110shared_ptrIN17storeservicescore22ProtocolDialogResponseEEE");
void config_ClientIdentifier(RequestContextConfig*, const String*) asm("_ZN17storeservicescore20RequestContextConfig19setClientIdentifierERKNSt6__ndk112basic_stringIcNS1_11char_traitsIcEENS1_9allocatorIcEEEE");
void config_VersionIdentifier(RequestContextConfig*, const String*) asm("_ZN17storeservicescore20RequestContextConfig20setVersionIdentifierERKNSt6__ndk112basic_stringIcNS1_11char_traitsIcEENS1_9allocatorIcEEEE");
void config_PlatformIdentifier(RequestContextConfig*, const String*) asm("_ZN17storeservicescore20RequestContextConfig21setPlatformIdentifierERKNSt6__ndk112basic_stringIcNS1_11char_traitsIcEENS1_9allocatorIcEEEE");
void config_ProductVersion(RequestContextConfig*, const String*) asm("_ZN17storeservicescore20RequestContextConfig17setProductVersionERKNSt6__ndk112basic_stringIcNS1_11char_traitsIcEENS1_9allocatorIcEEEE");
void config_DeviceModel(RequestContextConfig*, const String*) asm("_ZN17storeservicescore20RequestContextConfig14setDeviceModelERKNSt6__ndk112basic_stringIcNS1_11char_traitsIcEENS1_9allocatorIcEEEE");
void config_BuildVersion(RequestContextConfig*, const String*) asm("_ZN17storeservicescore20RequestContextConfig15setBuildVersionERKNSt6__ndk112basic_stringIcNS1_11char_traitsIcEENS1_9allocatorIcEEEE");
void config_LocaleIdentifier(RequestContextConfig*, const String*) asm("_ZN17storeservicescore20RequestContextConfig19setLocaleIdentifierERKNSt6__ndk112basic_stringIcNS1_11char_traitsIcEENS1_9allocatorIcEEEE");
void config_LanguageIdentifier(RequestContextConfig*, const String*) asm("_ZN17storeservicescore20RequestContextConfig21setLanguageIdentifierERKNSt6__ndk112basic_stringIcNS1_11char_traitsIcEENS1_9allocatorIcEEEE");
void* native_new(unsigned long) asm("_Znwm");
extern void* credentials_vtable[] asm("_ZTVNSt6__ndk120__shared_ptr_emplaceIN17storeservicescore19CredentialsResponseENS_9allocatorIS2_EEEE");
extern void* dialog_vtable[] asm("_ZTVNSt6__ndk120__shared_ptr_emplaceIN17storeservicescore22ProtocolDialogResponseENS_9allocatorIS2_EEEE");
}
}

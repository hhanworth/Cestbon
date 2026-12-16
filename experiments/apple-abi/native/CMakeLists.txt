cmake_minimum_required(VERSION 3.25)
project(wrapper-lite-native LANGUAGES C CXX)

if(NOT CMAKE_SYSTEM_NAME STREQUAL "Linux" OR NOT CMAKE_SYSTEM_PROCESSOR MATCHES "^(x86_64|amd64|AMD64)$")
    message(FATAL_ERROR "This ABI combination requires Linux x86_64")
endif()
set(CMAKE_C_STANDARD 99)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)
set(LIBHYBRIS_SOURCE "" CACHE PATH "libhybris checkout at the documented commit")
set(ANDROID_HEADERS_DIR "" CACHE PATH "AOSP native_handle.h headers directory")
set(APPLE_RUNTIME_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../runtime" CACHE PATH "Private runtime prepared by prepare.py")
find_program(ANDROID_CLANG clang++ REQUIRED)
include(cmake/Libhybris.cmake)

add_executable(wrapper-lite-native main.cpp loader.cpp)
target_include_directories(wrapper-lite-native PRIVATE "${LIBHYBRIS_SOURCE}/hybris/include")
target_compile_options(wrapper-lite-native PRIVATE -Wall -Wextra -Wpedantic -Werror)
target_link_libraries(wrapper-lite-native PRIVATE hybris-common dl)
set_target_properties(wrapper-lite-native PROPERTIES BUILD_RPATH_USE_ORIGIN TRUE BUILD_RPATH "$ORIGIN/hybris")
add_dependencies(wrapper-lite-native hybris-mm)

set(APPLE_SHIM "${CMAKE_CURRENT_BINARY_DIR}/android/libcestbon_apple_abi.so")
file(MAKE_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/android")
set(android_link_inputs
    "${APPLE_RUNTIME_DIR}/lib64/libandroidappmusic.so"
    "${APPLE_RUNTIME_DIR}/lib64/libstoreservicescore.so"
    "${APPLE_RUNTIME_DIR}/lib64/libmediaplatform.so"
    "${APPLE_RUNTIME_DIR}/lib64/libc++_shared.so"
    "${APPLE_RUNTIME_DIR}/lib64/libCoreFoundation.so"
    "${APPLE_RUNTIME_DIR}/lib64/libc.so")
add_custom_command(OUTPUT "${APPLE_SHIM}"
    COMMAND "${ANDROID_CLANG}" --target=x86_64-linux-android22 -std=c++17
        -fPIC -shared -ffreestanding -nostdlib -fuse-ld=bfd -fvisibility=hidden
        -Wall -Wextra -Werror -O2 -fexceptions
        -Wl,--no-undefined -Wl,-soname,libcestbon_apple_abi.so
        "${CMAKE_CURRENT_SOURCE_DIR}/shim/apple_abi.cpp"
        "${CMAKE_CURRENT_SOURCE_DIR}/shim/account_probe.cpp"
        "${CMAKE_CURRENT_SOURCE_DIR}/shim/account.cpp"
        "${CMAKE_CURRENT_SOURCE_DIR}/shim/asset.cpp"
        "${CMAKE_CURRENT_SOURCE_DIR}/shim/lyrics.cpp"
        "${CMAKE_CURRENT_SOURCE_DIR}/shim/library.cpp"
        "${CMAKE_CURRENT_SOURCE_DIR}/shim/aac_probe.cpp"
        "${CMAKE_CURRENT_SOURCE_DIR}/shim/alac_probe.cpp"
        "${CMAKE_CURRENT_SOURCE_DIR}/shim/renderer.cpp"
        ${android_link_inputs} -o "${APPLE_SHIM}"
    DEPENDS shim/alac_probe.cpp shim/library.cpp shim/library.h shim/lyrics.cpp shim/lyrics.h shim/asset.cpp shim/asset.h shim/renderer.cpp shim/renderer.h shim/apple_abi.cpp shim/account_probe.cpp shim/account.cpp shim/account_imports.h shim/aac_probe.cpp shim/api.h shim/import.h ${android_link_inputs}
    VERBATIM)
add_custom_target(apple-abi-shim ALL DEPENDS "${APPLE_SHIM}")
add_dependencies(wrapper-lite-native apple-abi-shim)

include(CTest)
if(BUILD_TESTING)
    add_test(NAME native-help COMMAND wrapper-lite-native --help)
    find_package(Python3 REQUIRED COMPONENTS Interpreter)
    foreach(case IN ITEMS call missing-dependency wrong-isa missing-symbol missing-fairplay-core)
        add_test(NAME native-${case} COMMAND "${Python3_EXECUTABLE}"
            "${CMAKE_CURRENT_SOURCE_DIR}/tests/runtime.py" ${case}
            "$<TARGET_FILE:wrapper-lite-native>" "${APPLE_RUNTIME_DIR}" "${ANDROID_CLANG}")
        set_tests_properties(native-${case} PROPERTIES TIMEOUT 20)
    endforeach()
endif()

# Self-owned Bionic fixture and recoverable initialization, without Apple calls.
if(BUILD_TESTING)
    set(OWNED_SHIM "${CMAKE_CURRENT_BINARY_DIR}/owned/libowned_abi.so")
    file(MAKE_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/owned")
    add_custom_command(OUTPUT "${OWNED_SHIM}"
        COMMAND "${ANDROID_CLANG}" --target=x86_64-linux-android22 -std=c++17
            -shared -fPIC -ffreestanding -fno-stack-protector -nostdlib -fuse-ld=bfd
            "${CMAKE_CURRENT_SOURCE_DIR}/tests/owned_abi.cpp" -o "${OWNED_SHIM}"
        DEPENDS tests/owned_abi.cpp shim/api.h VERBATIM)
    add_custom_target(owned-abi ALL DEPENDS "${OWNED_SHIM}")
    add_executable(loader-init-test tests/loader_init.c)
    target_link_libraries(loader-init-test PRIVATE dl)
    add_dependencies(loader-init-test hybris-common hybris-mm owned-abi)
    add_test(NAME native-owned-abi COMMAND loader-init-test
        "$<TARGET_FILE:hybris-common>" "$<TARGET_FILE:hybris-mm>"
        "${CMAKE_CURRENT_BINARY_DIR}/owned" "${OWNED_SHIM}" success)
    add_executable(asset-async-test tests/asset_async.cpp)
    target_compile_options(asset-async-test PRIVATE -Wall -Wextra -Wpedantic -Werror -UNDEBUG)
    add_test(NAME native-asset-async COMMAND asset-async-test)
    set_tests_properties(native-asset-async PROPERTIES TIMEOUT 5)
    add_executable(media-lifetime-test tests/media_lifetime.cpp)
    target_compile_options(media-lifetime-test PRIVATE
        -Wall -Wextra -Wpedantic -Werror -UNDEBUG -ffunction-sections -fdata-sections)
    target_link_options(media-lifetime-test PRIVATE -Wl,--gc-sections)
    add_test(NAME native-media-lifetime COMMAND media-lifetime-test)
    set_tests_properties(native-media-lifetime PROPERTIES TIMEOUT 5)
    set_tests_properties(native-owned-abi PROPERTIES TIMEOUT 10 ENVIRONMENT
        "HYBRIS_ANDROID_SDK_VERSION=999;HYBRIS_LINKER_DIR=/nonexistent;HYBRIS_LD_LIBRARY_PATH=/nonexistent;HYBRIS_LD_PRELOAD=/nonexistent/preload.so")
    add_test(NAME native-missing-linker COMMAND loader-init-test
        "$<TARGET_FILE:hybris-common>" "${CMAKE_CURRENT_BINARY_DIR}/nonexistent.so"
        "${CMAKE_CURRENT_BINARY_DIR}/owned" "${OWNED_SHIM}" failure)
    add_test(NAME native-missing-linker-symbol COMMAND loader-init-test
        "$<TARGET_FILE:hybris-common>" "$<TARGET_FILE:hybris-common>"
        "${CMAKE_CURRENT_BINARY_DIR}/owned" "${OWNED_SHIM}" failure)
endif()

if(BUILD_TESTING)
    add_executable(alac-render-test tests/alac.cpp loader.cpp)
    target_include_directories(alac-render-test PRIVATE "${LIBHYBRIS_SOURCE}/hybris/include")
    target_compile_options(alac-render-test PRIVATE -Wall -Wextra -Wpedantic -Werror)
    target_link_libraries(alac-render-test PRIVATE hybris-common dl)
    set_target_properties(alac-render-test PROPERTIES BUILD_RPATH_USE_ORIGIN TRUE BUILD_RPATH "$ORIGIN/hybris")
    add_dependencies(alac-render-test hybris-mm apple-abi-shim)
    add_test(NAME native-alac-render COMMAND alac-render-test "${APPLE_RUNTIME_DIR}"
        "${CMAKE_CURRENT_SOURCE_DIR}/../../../crates/cestbon-audio/tests/fixtures/stereo-24.m4a")
    set_tests_properties(native-alac-render PROPERTIES TIMEOUT 20)
endif()

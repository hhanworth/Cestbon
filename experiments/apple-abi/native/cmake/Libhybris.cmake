# Only the common Bionic hooks and Marshmallow loader are needed by this runtime.
# Source lists match libhybris common/Makefile.am and common/mm/Makefile.am.
if(NOT EXISTS "${LIBHYBRIS_SOURCE}/hybris/common/mm/linker.cpp")
    message(FATAL_ERROR "Set LIBHYBRIS_SOURCE to the prepared libhybris source")
endif()
if(NOT EXISTS "${ANDROID_HEADERS_DIR}/cutils/native_handle.h")
    message(FATAL_ERROR "Set ANDROID_HEADERS_DIR to the prepared AOSP headers")
endif()
set(HYBRIS "${LIBHYBRIS_SOURCE}/hybris")
set(HYBRIS_CONFIG "${CMAKE_CURRENT_BINARY_DIR}/hybris-config")
file(MAKE_DIRECTORY "${HYBRIS_CONFIG}")
file(CONFIGURE OUTPUT "${HYBRIS_CONFIG}/config.h" CONTENT "#pragma once\n#define _GNU_SOURCE 1\n")
file(CONFIGURE OUTPUT "${HYBRIS_CONFIG}/android-config.h" CONTENT "#pragma once\n")
add_library(hybris-common SHARED
    "${HYBRIS}/common/hooks.c" "${HYBRIS}/common/hooks_shm.c"
    "${HYBRIS}/common/strlcpy.c" "${HYBRIS}/common/strlcat.c"
    "${HYBRIS}/common/logging.c" "${HYBRIS}/common/native_handle.c"
    "${HYBRIS}/common/sysconf.c" "${HYBRIS}/common/dso_handle_counters.cpp"
    "${HYBRIS}/common/legacy_properties/properties.c"
    "${HYBRIS}/common/legacy_properties/cache.c")
target_include_directories(hybris-common PRIVATE
    "${HYBRIS_CONFIG}" "${ANDROID_HEADERS_DIR}" "${HYBRIS}/include" "${HYBRIS}/common")
target_compile_definitions(hybris-common PRIVATE _GNU_SOURCE WANT_LINKER_MM=1 NO_RUNTIME_PROPERTY_CACHE
    LINKER_PLUGIN_DIR="/usr/lib/cestbon/apple-runtime/hybris/linker")
target_link_libraries(hybris-common PRIVATE dl rt pthread)
set_target_properties(hybris-common PROPERTIES LIBRARY_OUTPUT_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/hybris")

set(MM "${HYBRIS}/common/mm")
add_library(hybris-mm MODULE
    "${MM}/hybris_compat.cpp" "${MM}/dlfcn.cpp"
    "${MM}/linker_allocator.cpp" "${MM}/linker_block_allocator.cpp"
    "${MM}/linker.cpp" "${MM}/linker_memory.cpp" "${MM}/linker_phdr.cpp"
    "${MM}/linker_sdk_versions.cpp" "${MM}/rt.cpp"
    "${HYBRIS}/common/strlcpy.c" "${HYBRIS}/common/strlcat.c")
target_include_directories(hybris-mm PRIVATE "${HYBRIS}/include" "${HYBRIS}/common"
    "${MM}/bionic/libc" "${MM}/bionic/libc/include" "${ANDROID_HEADERS_DIR}")
target_compile_definitions(hybris-mm PRIVATE _GNU_SOURCE DEFAULT_HYBRIS_LD_LIBRARY_PATH="")
# common/hooks.c expects this prefixed entry for Android C++ stack unwinding.
target_compile_definitions(hybris-mm PRIVATE dl_iterate_phdr=android_dl_iterate_phdr)
target_compile_options(hybris-mm PRIVATE -fno-stack-protector)
target_link_libraries(hybris-mm PRIVATE dl)
set_target_properties(hybris-mm PROPERTIES PREFIX "" OUTPUT_NAME "mm"
    CXX_STANDARD 11 LIBRARY_OUTPUT_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/hybris/linker")

#!/usr/bin/env bash
set -euo pipefail
native_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
repo_dir=$(cd -- "$native_dir/../../.." && pwd)
sources_dir="$repo_dir/target/apple-abi-sources"
build_dir="$repo_dir/target/wrapper-lite-native/native"
runtime_dir="$native_dir/../runtime"
libraries_only=false
if [[ ${1:-} == --libraries-only ]]; then libraries_only=true; shift; fi
if [[ $# -gt 1 || ${1:-} == --help ]]; then
    echo "Usage: $0 [--libraries-only] [LOCAL_PINNED_WRAPPER_SOURCE]" >&2
    [[ ${1:-} == --help && $# == 1 ]] && exit 0
    exit 2
fi
cmake_bin=${CMAKE:-cmake}
if [[ -z ${CMAKE:-} ]] && ! command -v cmake >/dev/null; then
    cmake_bin="$repo_dir/target/apple-abi-tools/cmake/data/bin/cmake"
fi
if [[ ! -x $(command -v "$cmake_bin" || true) ]]; then
    echo 'CMake >= 3.25 is required; set CMAKE to its executable.' >&2
    exit 1
fi
prepare=(--sources "$sources_dir" --runtime "$runtime_dir")
if [[ $# == 1 ]]; then prepare+=(--wrapper "$1"); fi
python3 "$native_dir/prepare.py" "${prepare[@]}"
"$cmake_bin" -S "$native_dir" -B "$build_dir" \
    -DLIBHYBRIS_SOURCE="$sources_dir/libhybris" \
    -DANDROID_HEADERS_DIR="$sources_dir/android-headers" \
    -DAPPLE_RUNTIME_DIR="$runtime_dir" -DCMAKE_BUILD_TYPE=RelWithDebInfo
targets=()
if $libraries_only; then targets=(--target hybris-common hybris-mm apple-abi-shim); fi
"$cmake_bin" --build "$build_dir" "${targets[@]}" --parallel "${CMAKE_BUILD_PARALLEL_LEVEL:-4}"
mkdir -p "$runtime_dir/hybris/linker" "$runtime_dir/android"
for component in hybris/libhybris-common.so hybris/linker/mm.so android/libcestbon_apple_abi.so; do
    install -m 0755 "$build_dir/$component" "$runtime_dir/$component"
done
printf 'native_libraries=%s\n' "$build_dir"
printf 'complete_runtime=%s\n' "$runtime_dir"
if ! $libraries_only; then printf 'Run: %q --runtime %q --call\n' "$build_dir/wrapper-lite-native" "$runtime_dir"; fi

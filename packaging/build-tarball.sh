#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
output_dir="${1:-$repo_root/dist}"
version="${CESTBON_VERSION:-0.1.0}"
source_epoch="${SOURCE_DATE_EPOCH:-0}"
runtime_dir="${CESTBON_APPLE_RUNTIME:-$repo_root/experiments/apple-abi/runtime}"
staging="$(mktemp -d)"
app="$staging/cestbon-$version"
trap 'rm -rf -- "$staging"' EXIT

mkdir -p "$output_dir" "$app/share/applications" "$app/share/icons/hicolor/512x512/apps"

if [[ ! -f "$runtime_dir/lib64/libandroidappmusic.so" ]]; then
    echo '缺少 Apple 运行库；请先运行 experiments/apple-abi/native/build.sh --libraries-only LOCAL_PINNED_WRAPPER_SOURCE。' >&2
    exit 1
fi
if [[ -z ${CESTBON_APPLE_RUNTIME:-} ]] && \
   { [[ ! -f "$runtime_dir/hybris/libhybris-common.so" ]] || [[ ! -f "$runtime_dir/hybris/linker/mm.so" ]] || [[ ! -f "$runtime_dir/android/libcestbon_apple_abi.so" ]]; }; then
    bash "$repo_root/experiments/apple-abi/native/build.sh" --libraries-only
fi
for component in hybris/libhybris-common.so hybris/linker/mm.so android/libcestbon_apple_abi.so; do
    if [[ ! -f "$runtime_dir/$component" ]]; then
        printf 'Apple 运行目录不完整：%s\n' "$runtime_dir/$component" >&2
        exit 1
    fi
done
export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }--remap-path-prefix=$HOME=/build --remap-path-prefix=$repo_root=/usr/src/cestbon"
CESTBON_PACKAGE_RUNTIME=external CESTBON_VERSION="$version" cargo build --manifest-path "$repo_root/Cargo.toml" --locked --profile dist -p cestbon -p cestbon-bridge --bins
install -s -m 0755 "$repo_root/target/dist/cestbon" "$app/cestbon"
install -s -m 0755 "$repo_root/target/dist/cestbon-catalog" "$app/cestbon-catalog"
install -m 0644 "$repo_root/packaging/cestbon.desktop" "$app/share/applications/cestbon.desktop"
install -m 0644 "$repo_root/packaging/cestbon.png" "$app/share/icons/hicolor/512x512/apps/cestbon.png"
install -m 0644 "$repo_root/README.md" "$app/README.md"
install -Dm 0644 "$repo_root/doc/README.en.md" "$app/doc/README.en.md"
install -Dm 0644 "$repo_root/packaging/cestbon.png" "$app/packaging/cestbon.png"
install -d "$app/docs/assets"
install -m 0644 "$repo_root"/docs/assets/{artist,glass,lyrics,radio,headphones}.webp "$app/docs/assets/"
licenses="$app/share/licenses/cestbon"
install -d "$licenses"
install -m 0644 "$repo_root"/{LICENSE,COPYRIGHT} "$licenses/"
(cd "$repo_root" && cp --parents vendor/{softbuffer,femtovg}/LICENSE-{APACHE,MIT} \
    vendor/i-slint-renderer-femtovg/LICENSES/* experiments/apple-abi/native/LICENSE.wrapper \
    experiments/apple-abi/native/patches/{LICENSE.Apache2,NOTICE.libhybris-mm} "$licenses/")
mkdir -p "$app/apple-runtime"
cp -a "$runtime_dir/hybris" "$runtime_dir/android" "$runtime_dir/lib64" "$app/apple-runtime/"
for notice in dependencies.json notices; do
    if [[ -e "$runtime_dir/$notice" ]]; then
        cp -a "$runtime_dir/$notice" "$app/apple-runtime/"
    fi
done

archive="$output_dir/cestbon-$version-linux-$(uname -m).tar.gz"
tar --sort=name --mtime="@$source_epoch" --owner=0 --group=0 --numeric-owner \
    -czf "$archive" -C "$staging" "cestbon-$version"
printf '%s\n' "$archive"
